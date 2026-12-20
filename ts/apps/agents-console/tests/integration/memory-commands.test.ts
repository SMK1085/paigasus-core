// SPDX-License-Identifier: Apache-2.0
//
// The four memory actions of the inbox (SMA-799 PR 3, Task 7), run through the real clients against the
// fake agent host. The fake host sends a message with a marker, and a path and a content in the message.
// No result and no log line may hold any of them.
import { Code, ConnectError } from '@connectrpc/connect';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { resetDiscoveryForTest } from '@paigasus/console-core';
import { agentsError } from '@paigasus/console-core/testing';
import { InboxAccess } from '@paigasus/sdk/agents';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';
import { MEMORY_CAPABILITIES, inboxPrnOf, operatedInbox, operatorMethods, resetHost } from './operator-support';
import { operatorHost } from './host-fake';

const { deleteMemoryFileAction, getMemoryFileAction, listMemoryFilesAction, putMemoryFileAction } = await import('../../app/(console)/orgs/[org]/inboxes/[inbox]/actions');

const MARKER = 'HOST-MESSAGE-MARKER-4711 /notes/secret.md SECRET-MEMORY-CONTENT-4711';
const INBOX_PRN = inboxPrnOf();
const FILES = [{ inboxPrn: INBOX_PRN, path: '/a.md', content: 'hello' }];

let env: IntegrationEnv;

beforeAll(async () => {
  env = await startIntegrationEnv();
});
afterAll(async () => {
  await stopIntegrationEnv(env);
});
beforeEach(async () => {
  await installSession();
  resetHost(env, MEMORY_CAPABILITIES);
});
afterEach(() => {
  resetDiscoveryForTest();
  vi.restoreAllMocks();
});

type Req = Record<string, unknown>;
const serve = (inbox: Record<string, unknown> = operatedInbox(), over: Record<string, (req: never) => unknown> = {}): void => {
  env.agents.setHandlers({ ...operatorHost({ inboxes: [inbox], memory: FILES }), ...over });
};
const calls = (method: string): Req[] => env.agents.operatorCalls.filter((call) => call.method === method).map((call) => call.request as Req);
const fail = (reason: string, code: Code, metadata?: Record<string, string>) => (): never => {
  throw agentsError(code, reason, MARKER, metadata);
};
const lost = (code: Code) => (): never => {
  throw new ConnectError(MARKER, code);
};
const write = { inboxPrn: INBOX_PRN, path: '/a.md', content: 'new', expected: { kind: 'version', version: 'v1' } } as const;
const del = { inboxPrn: INBOX_PRN, path: '/a.md', version: 'v1' };

const rows = [
  ['memory-conflict', Code.Aborted, undefined, { kind: 'conflict' }],
  ['not-found', Code.NotFound, undefined, { kind: 'not-found' }],
  ['agent-archived', Code.FailedPrecondition, undefined, { kind: 'archived' }],
  ['invalid-memory-file', Code.InvalidArgument, { rule: 'content-nul' }, { kind: 'invalid', rule: 'content-nul' }],
  ['invalid-memory-file', Code.InvalidArgument, { rule: 'path-under-file' }, { kind: 'invalid', rule: 'path-under-file' }],
  ['invalid-memory-file', Code.InvalidArgument, { rule: 'a-new-rule' }, { kind: 'invalid', rule: null }],
  ['invalid-memory-file', Code.InvalidArgument, undefined, { kind: 'invalid', rule: null }],
  ['memory-limit-reached', Code.FailedPrecondition, { limit: 'store-files' }, { kind: 'limit', limit: 'store-files' }],
  ['memory-limit-reached', Code.FailedPrecondition, { limit: '/notes/secret.md' }, { kind: 'limit', limit: null }],
  ['forbidden', Code.PermissionDenied, undefined, { kind: 'forbidden' }],
  ['invalid-token', Code.Unauthenticated, undefined, { kind: 'relogin' }],
] as const;

describe('the read actions', () => {
  it('lists the files with the view of the host', async () => {
    serve();
    const result = await listMemoryFilesAction(INBOX_PRN);
    expect(result).toEqual({ kind: 'ok', list: { files: [{ path: '/a.md', sizeBytes: 5 }], canEdit: true, runActive: false, maxFileBytes: 65536 } });
    expect(calls('ListMemoryFiles')).toEqual([expect.objectContaining({ inboxPrn: INBOX_PRN })]);
  });

  it('reads one file with its version', async () => {
    serve();
    expect(await getMemoryFileAction(INBOX_PRN, '/a.md')).toEqual({ kind: 'ok', file: { path: '/a.md', content: 'hello', version: 'v1', runActive: false, maxFileBytes: 65536 } });
  });

  it('gives forbidden and no content for an admin answer of a leaky host', async () => {
    serve(operatedInbox({ access: InboxAccess.ADMIN }), {
      getMemoryFile: () => ({ path: '/a.md', content: 'SECRET-MEMORY-CONTENT-4711', version: 'v9', access: InboxAccess.ADMIN, runActive: false, maxFileBytes: 65536n }),
    });
    const result = await getMemoryFileAction(INBOX_PRN, '/a.md');
    expect(result).toEqual({ kind: 'forbidden' });
    expect(JSON.stringify(result)).not.toContain('SECRET');
  });

  it('gives forbidden to a real admin answer, with no content', async () => {
    serve(operatedInbox({ access: InboxAccess.ADMIN }));
    expect(await getMemoryFileAction(INBOX_PRN, '/a.md')).toEqual({ kind: 'forbidden' });
  });
});

describe('the failure table', () => {
  it.each(rows)('maps %s %s to a write failure', async (reason, code, metadata, expected) => {
    serve(undefined, { putMemoryFile: fail(reason, code, metadata), deleteMemoryFile: fail(reason, code, metadata) });
    expect(await putMemoryFileAction(write)).toEqual(expected);
    expect(await deleteMemoryFileAction(del)).toEqual(expected);
  });

  it.each(rows)('maps %s %s to a read failure', async (reason, code, metadata, expected) => {
    serve(undefined, { getMemoryFile: fail(reason, code, metadata) });
    expect(await getMemoryFileAction(INBOX_PRN, '/a.md')).toEqual(expected);
  });

  it.each([
    ['store-unavailable', Code.Unavailable],
    ['internal', Code.Internal],
  ] as const)('gives unknown-result for a write and unavailable for a read: %s', async (reason, code) => {
    serve(undefined, { putMemoryFile: fail(reason, code), deleteMemoryFile: fail(reason, code), getMemoryFile: fail(reason, code), listMemoryFiles: fail(reason, code) });
    expect(await putMemoryFileAction(write)).toMatchObject({ kind: 'unknown-result' });
    expect(await deleteMemoryFileAction(del)).toMatchObject({ kind: 'unknown-result' });
    expect(await getMemoryFileAction(INBOX_PRN, '/a.md')).toMatchObject({ kind: 'unavailable' });
    expect(await listMemoryFilesAction(INBOX_PRN)).toMatchObject({ kind: 'unavailable' });
  });

  it.each([Code.Unavailable, Code.DeadlineExceeded, Code.Unknown])('gives unknown-result for a lost answer of a write, and unavailable for a read (%s)', async (code) => {
    serve(undefined, { putMemoryFile: lost(code), deleteMemoryFile: lost(code), getMemoryFile: lost(code), listMemoryFiles: lost(code) });
    expect(await putMemoryFileAction(write)).toMatchObject({ kind: 'unknown-result' });
    expect(await deleteMemoryFileAction(del)).toMatchObject({ kind: 'unknown-result' });
    expect(await getMemoryFileAction(INBOX_PRN, '/a.md')).toMatchObject({ kind: 'unavailable' });
    expect(await listMemoryFilesAction(INBOX_PRN)).toMatchObject({ kind: 'unavailable' });
  });

  it.each(['iam-unavailable', 'service-migrating'])('keeps %s as unavailable for a write', async (reason) => {
    serve(undefined, { putMemoryFile: fail(reason, Code.Unavailable) });
    expect(await putMemoryFileAction(write)).toMatchObject({ kind: 'unavailable' });
  });

  it('carries no host message, path or content in any result', async () => {
    serve(undefined, { putMemoryFile: fail('store-unavailable', Code.Unavailable), getMemoryFile: fail('forbidden', Code.PermissionDenied) });
    const results = [await putMemoryFileAction(write), await getMemoryFileAction(INBOX_PRN, '/a.md')];
    expect(JSON.stringify(results)).not.toMatch(/MARKER|secret|SECRET/);
  });
});

describe('putMemoryFileAction', () => {
  it('passes the content byte for byte', async () => {
    serve();
    const content = '\n\r\na é\u{1F600}\r\n\n';
    const result = await putMemoryFileAction({ ...write, content });
    expect(calls('PutMemoryFile')[0]?.['content']).toBe(content);
    expect(result).toMatchObject({ kind: 'saved', file: { path: '/a.md', content } });
  });

  it('makes one write and one read, and gives the new version', async () => {
    serve();
    const result = await putMemoryFileAction(write);
    expect(operatorMethods(env)).toEqual(['PutMemoryFile', 'GetMemoryFile']);
    expect(result).toMatchObject({ kind: 'saved', file: { version: 'v2', content: 'new' } });
  });

  it('sends must_not_exist for an absent file and the version for a known one', async () => {
    serve();
    await putMemoryFileAction({ ...write, path: '/b.md', expected: { kind: 'absent' } });
    await putMemoryFileAction(write);
    const sent = calls('PutMemoryFile').map((req) => req['expected']);
    expect(sent).toEqual([expect.objectContaining({ case: 'mustNotExist', value: true }), expect.objectContaining({ case: 'version', value: 'v1' })]);
  });

  it('gives saved with a null file when the read after the write fails', async () => {
    serve(undefined, { getMemoryFile: fail('store-unavailable', Code.Unavailable) });
    expect(await putMemoryFileAction(write)).toEqual({ kind: 'saved', file: null });
  });

  it('gives saved with a null file when the read after the write is an admin answer', async () => {
    serve(undefined, { getMemoryFile: () => ({ path: '/a.md', content: 'x', version: 'v', access: InboxAccess.ADMIN, runActive: false, maxFileBytes: 1n }) });
    expect(await putMemoryFileAction(write)).toEqual({ kind: 'saved', file: null });
  });

  it('makes no host call for a string that is not well-formed UTF-16', async () => {
    serve();
    expect(await putMemoryFileAction({ ...write, content: 'a\uD800b' })).toEqual({ kind: 'invalid', rule: null });
    expect(await putMemoryFileAction({ ...write, path: '/a\uDC00' })).toEqual({ kind: 'invalid', rule: null });
    expect(await getMemoryFileAction(INBOX_PRN, '/a\uDC00')).toEqual({ kind: 'invalid', rule: null });
    expect(await deleteMemoryFileAction({ ...del, path: '/a\uDC00' })).toEqual({ kind: 'invalid', rule: null });
    expect(operatorMethods(env)).toEqual([]);
  });

  it.each([
    ['no object', null],
    ['an inbox that is not one', { ...write, inboxPrn: 'prn:pgs:agents::x:agent/y' }],
    ['a path that is a number', { ...write, path: 7 }],
    ['a content that is a number', { ...write, content: 7 }],
    ['no expected', { inboxPrn: INBOX_PRN, path: '/a.md', content: 'x' }],
    ['an unknown expected kind', { ...write, expected: { kind: 'any' } }],
    ['an empty version', { ...write, expected: { kind: 'version', version: '' } }],
    ['a version that is a number', { ...write, expected: { kind: 'version', version: 1 } }],
  ])('makes no host call for %s', async (_name, input) => {
    serve();
    expect(await putMemoryFileAction(input as never)).toEqual({ kind: 'forbidden' });
    expect(operatorMethods(env)).toEqual([]);
  });

  it('gives a write error of the real fake as the closed rule', async () => {
    serve();
    expect(await putMemoryFileAction({ ...write, content: 'a\0b' })).toEqual({ kind: 'invalid', rule: 'content-nul' });
    expect(await putMemoryFileAction({ ...write, expected: { kind: 'version', version: 'v99' } })).toEqual({ kind: 'conflict' });
    expect(await putMemoryFileAction({ ...write, path: '/x/', expected: { kind: 'absent' } })).toEqual({ kind: 'invalid', rule: 'path-invalid' });
  });
});

describe('the other actions with a bad shape', () => {
  it.each([
    ['a list with a bad inbox', () => listMemoryFilesAction('nope')],
    ['a get with a bad inbox', () => getMemoryFileAction('nope', '/a.md')],
    ['a get with a path that is a number', () => getMemoryFileAction(INBOX_PRN, 7 as never)],
    ['a delete with no version', () => deleteMemoryFileAction({ inboxPrn: INBOX_PRN, path: '/a.md' } as never)],
    ['a delete with an empty version', () => deleteMemoryFileAction({ ...del, version: '' })],
    ['a delete with null', () => deleteMemoryFileAction(null as never)],
  ])('makes no host call for %s', async (_name, run) => {
    serve();
    expect(await run()).toEqual({ kind: 'forbidden' });
    expect(operatorMethods(env)).toEqual([]);
  });

  it('deletes a file with its version', async () => {
    serve();
    expect(await deleteMemoryFileAction(del)).toEqual({ kind: 'deleted' });
    expect(calls('DeleteMemoryFile')).toEqual([expect.objectContaining({ inboxPrn: INBOX_PRN, path: '/a.md', version: 'v1' })]);
  });
});

describe('no session', () => {
  it('gives relogin and makes no call, for each action', async () => {
    const { resetNextHeaders } = await import('../support/next-headers');
    resetNextHeaders();
    serve();
    expect(await listMemoryFilesAction(INBOX_PRN)).toEqual({ kind: 'relogin' });
    expect(await getMemoryFileAction(INBOX_PRN, '/a.md')).toEqual({ kind: 'relogin' });
    expect(await putMemoryFileAction(write)).toEqual({ kind: 'relogin' });
    expect(await deleteMemoryFileAction(del)).toEqual({ kind: 'relogin' });
    expect(operatorMethods(env)).toEqual([]);
  });
});

describe('the log', () => {
  it('logs no path, no content and no version, on stdout and stderr, for every failure row', async () => {
    const lines: string[] = [];
    const capture = (chunk: unknown): boolean => {
      lines.push(String(chunk));
      return true;
    };
    vi.spyOn(process.stdout, 'write').mockImplementation(capture);
    vi.spyOn(process.stderr, 'write').mockImplementation(capture);
    const content = 'SECRET-MEMORY-CONTENT-4711';
    for (const [reason, code, metadata] of [...rows, ['store-unavailable', Code.Unavailable, undefined], ['internal', Code.Internal, undefined]] as const) {
      const failing = fail(reason, code, metadata);
      serve(undefined, { putMemoryFile: failing, deleteMemoryFile: failing, getMemoryFile: failing, listMemoryFiles: failing });
      await putMemoryFileAction({ ...write, path: '/notes/secret.md', content, expected: { kind: 'version', version: 'VERSION-4711' } });
      await deleteMemoryFileAction({ ...del, path: '/notes/secret.md', version: 'VERSION-4711' });
      await getMemoryFileAction(INBOX_PRN, '/notes/secret.md');
      await listMemoryFilesAction(INBOX_PRN);
    }
    serve(undefined, { putMemoryFile: lost(Code.Unavailable) });
    await putMemoryFileAction({ ...write, path: '/notes/secret.md', content });
    const log = lines.join('');
    expect(log).toContain('agents.call_failed');
    expect(log).toContain('PutMemoryFile');
    expect(log).not.toMatch(/secret\.md|SECRET-MEMORY|\/notes|HOST-MESSAGE|VERSION-4711/);
  });
});

describe('the limits and guards', () => {
  it('gives path-invalid, with no call, for a path over 1024 characters, and rule null for a lone surrogate', async () => {
    serve();
    const long = `/${'a'.repeat(1024)}`;
    expect(await putMemoryFileAction({ ...write, path: long })).toEqual({ kind: 'invalid', rule: 'path-invalid' });
    expect(await getMemoryFileAction(INBOX_PRN, long)).toEqual({ kind: 'invalid', rule: 'path-invalid' });
    expect(await deleteMemoryFileAction({ ...del, path: long })).toEqual({ kind: 'invalid', rule: 'path-invalid' });
    expect(operatorMethods(env)).toEqual([]);
    // 1024 characters pass to the host, which refuses them itself.
    expect(await getMemoryFileAction(INBOX_PRN, `/${'a'.repeat(1023)}`)).toEqual({ kind: 'invalid', rule: 'path-invalid' });
    expect(operatorMethods(env)).toEqual(['GetMemoryFile']);
  });

  it('makes no call for a version that is not well-formed', async () => {
    serve();
    expect(await putMemoryFileAction({ ...write, expected: { kind: 'version', version: 'v\uD800' } })).toEqual({ kind: 'invalid', rule: null });
    expect(await deleteMemoryFileAction({ ...del, version: 'v\uDC00' })).toEqual({ kind: 'invalid', rule: null });
    expect(operatorMethods(env)).toEqual([]);
  });

  it('gives the text and the version of another writer, as a pair, when the read after the put holds them', async () => {
    serve(undefined, { getMemoryFile: () => ({ path: '/a.md', content: 'text of another writer', version: 'v77', access: InboxAccess.OWNER, runActive: false, maxFileBytes: 65536n }) });
    expect(await putMemoryFileAction(write)).toMatchObject({ kind: 'saved', file: { content: 'text of another writer', version: 'v77' } });
  });

  it('gives saved with no file when the read after the put holds another path', async () => {
    serve(undefined, { getMemoryFile: () => ({ path: '/other.md', content: 'x', version: 'v5', access: InboxAccess.OWNER, runActive: false, maxFileBytes: 65536n }) });
    expect(await putMemoryFileAction(write)).toEqual({ kind: 'saved', file: null });
  });

  it('gives unavailable, not a file, when a get holds another path', async () => {
    serve(undefined, { getMemoryFile: () => ({ path: '/other.md', content: 'x', version: 'v5', access: InboxAccess.OWNER, runActive: false, maxFileBytes: 65536n }) });
    expect(await getMemoryFileAction(INBOX_PRN, '/a.md')).toEqual({ kind: 'unavailable', correlationId: null });
  });

  it('gives saved with no file when the read after the put throws a plain error', async () => {
    const { putMemoryFile } = await import('../../app/(console)/orgs/[org]/inboxes/[inbox]/memory-commands');
    const operator = {
      putMemoryFile: () => Promise.resolve({}),
      getMemoryFile: () => Promise.reject(new TypeError('not a connect error')),
    };
    expect(await putMemoryFile({ operator: operator as never }, write)).toEqual({ kind: 'saved', file: null });
  });
});
