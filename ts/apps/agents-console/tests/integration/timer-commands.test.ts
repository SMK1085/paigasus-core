// SPDX-License-Identifier: Apache-2.0
//
// The two timer actions of the inbox (SMA-963 PR 2, Task 4), run through the real clients against the
// fake agent host. The fake host sends a message with a marker. No result and no log line may hold it.
import { Code, ConnectError } from '@connectrpc/connect';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { resetDiscoveryForTest } from '@paigasus/console-core';
import { agentsError, type FakeTimerSeed } from '@paigasus/console-core/testing';
import { InboxAccess, TimerStatus } from '@paigasus/sdk/agents';
import { installSession, startIntegrationEnv, stopIntegrationEnv, type IntegrationEnv } from './support';
import { TIMER_CAPABILITIES, inboxPrnOf, operatedInbox, operatorMethods, resetHost } from './operator-support';
import { operatorHost, type HostData } from './host-fake';

const { changeTimerAction, listTimersAction } = await import('../../app/(console)/orgs/[org]/inboxes/[inbox]/actions');

const MARKER = 'HOST-MESSAGE-MARKER-4711 NOTE-SECRET-4711';
const INBOX_PRN = inboxPrnOf();
const ID_ACTIVE = '0190a1f0-0000-7000-8000-000000000001';
const ID_PAUSED = '0190a1f0-0000-7000-8000-000000000002';
const ID_SCHEDULE = '0190a1f0-0000-7000-8000-000000000003';
const ID_OTHER = '0190a1f0-0000-7000-8000-000000000004';
const NOW = 1_767_225_600n;
const SLOT = NOW + 86_400n;

const SEEDS: readonly FakeTimerSeed[] = [
  { timerId: ID_ACTIVE, kind: 'follow-up', createdAt: NOW - 400n, scheduledAt: NOW + 3_600n, note: 'NOTE-SECRET-4711' },
  { timerId: ID_PAUSED, kind: 'follow-up', status: 'paused', createdAt: NOW - 300n, scheduledAt: NOW - 100n },
  { timerId: ID_SCHEDULE, kind: 'schedule', status: 'paused', createdAt: NOW - 200n, scheduledAt: NOW - 100n, cron: '0 9 * * *', tz: 'Europe/Berlin', slots: [SLOT, SLOT + 86_400n] },
];

const FAILED: FakeTimerSeed = { timerId: ID_OTHER, kind: 'follow-up', status: 'failed', createdAt: NOW - 50n, scheduledAt: NOW - 40n, failure: 'FAIL-TEXT' };

let env: IntegrationEnv;

beforeAll(async () => {
  env = await startIntegrationEnv();
});
afterAll(async () => {
  await stopIntegrationEnv(env);
});
beforeEach(async () => {
  await installSession();
  resetHost(env, TIMER_CAPABILITIES);
});
afterEach(() => {
  resetDiscoveryForTest();
  vi.restoreAllMocks();
});

type Req = Record<string, unknown>;
const serve = (inbox: Record<string, unknown> = operatedInbox(), over: Record<string, (req: never) => unknown> = {}, data: Partial<HostData> = {}): void => {
  env.agents.setHandlers({ ...operatorHost({ inboxes: [inbox], timers: SEEDS.map((seed) => ({ inboxPrn: INBOX_PRN, seed })), now: NOW, ...data }), ...over });
};
const calls = (method: string): Req[] => env.agents.operatorCalls.filter((call) => call.method === method).map((call) => call.request as Req);
const fail = (reason: string, code: Code) => (): never => {
  throw agentsError(code, reason, MARKER);
};
const lost = (code: Code) => (): never => {
  throw new ConnectError(MARKER, code);
};
const change = (timerId: string, what: 'pause' | 'resume' | 'cancel') => ({ inboxPrn: INBOX_PRN, timerId, change: what });
const list = { inboxPrn: INBOX_PRN, filter: 'live', pageToken: '' } as const;

const rows = [
  ['timer-not-active', Code.FailedPrecondition, { kind: 'not-active' }],
  ['agent-archived', Code.FailedPrecondition, { kind: 'archived' }],
  ['not-found', Code.NotFound, { kind: 'not-found' }],
  ['forbidden', Code.PermissionDenied, { kind: 'forbidden' }],
  ['invalid-token', Code.Unauthenticated, { kind: 'relogin' }],
] as const;

describe('changeTimerAction', () => {
  it('pauses, resumes and cancels with the bearer of the session, one call each', async () => {
    serve();
    const paused = await changeTimerAction(change(ID_ACTIVE, 'pause'));
    const resumed = await changeTimerAction(change(ID_PAUSED, 'resume'));
    const cancelled = await changeTimerAction(change(ID_ACTIVE, 'cancel'));
    expect(paused).toMatchObject({ kind: 'changed', change: 'pause', timer: { timerId: ID_ACTIVE, status: 'paused' } });
    expect(resumed).toMatchObject({ kind: 'changed', change: 'resume', timer: { timerId: ID_PAUSED, status: 'active' } });
    expect(cancelled).toMatchObject({ kind: 'changed', change: 'cancel', timer: { timerId: ID_ACTIVE, status: 'cancelled' } });
    expect(operatorMethods(env)).toEqual(['PauseTimer', 'ResumeTimer', 'CancelTimer']);
    expect(calls('PauseTimer')).toEqual([expect.objectContaining({ inboxPrn: INBOX_PRN, timerId: ID_ACTIVE })]);
    expect(calls('ResumeTimer')).toEqual([expect.objectContaining({ inboxPrn: INBOX_PRN, timerId: ID_PAUSED })]);
    expect(calls('CancelTimer')).toEqual([expect.objectContaining({ inboxPrn: INBOX_PRN, timerId: ID_ACTIVE })]);
    expect(env.agents.operatorCalls.every((call) => /^Bearer .+/.test(call.authorization ?? ''))).toBe(true);
  });

  it('lower-cases the timer id', async () => {
    serve();
    const result = await changeTimerAction(change(ID_ACTIVE.toUpperCase(), 'pause'));
    expect(result).toMatchObject({ kind: 'changed', timer: { timerId: ID_ACTIVE } });
    expect(calls('PauseTimer')[0]?.['timerId']).toBe(ID_ACTIVE);
  });

  it('a resume of a schedule gives the fixed next slot of the fake', async () => {
    serve();
    const result = await changeTimerAction(change(ID_SCHEDULE, 'resume'));
    expect(result).toMatchObject({ kind: 'changed', timer: { status: 'active', kind: 'schedule', tz: 'Europe/Berlin' } });
    // 1767312000 is 2026-01-02T00:00:00Z, which is 01:00 in Berlin.
    expect(JSON.stringify(result)).toContain('2 Jan 2026, 00:00 UTC (2 Jan 2026, 01:00 Europe/Berlin)');
  });

  it.each(rows)('maps %s to a failure', async (reason, code, expected) => {
    serve(undefined, { pauseTimer: fail(reason, code) });
    expect(await changeTimerAction(change(ID_ACTIVE, 'pause'))).toEqual(expected);
  });

  it('maps the answers of the fake host', async () => {
    serve();
    expect(await changeTimerAction(change(ID_PAUSED, 'pause'))).toEqual({ kind: 'not-active' });
    expect(await changeTimerAction(change(ID_OTHER, 'pause'))).toEqual({ kind: 'not-found' });
  });

  it('gives archived for an archived agent', async () => {
    serve(operatedInbox({ agentArchived: true }));
    expect(await changeTimerAction(change(ID_ACTIVE, 'pause'))).toEqual({ kind: 'archived' });
  });

  it.each([
    ['store-unavailable', Code.Unavailable, 'unknown-result'],
    ['internal', Code.Internal, 'unknown-result'],
    ['iam-unavailable', Code.Unavailable, 'unavailable'],
    ['service-migrating', Code.Unavailable, 'unavailable'],
  ] as const)('maps %s to %s for a change', async (reason, code, kind) => {
    serve(undefined, { pauseTimer: fail(reason, code), resumeTimer: fail(reason, code), cancelTimer: fail(reason, code) });
    for (const what of ['pause', 'resume', 'cancel'] as const) {
      expect(await changeTimerAction(change(ID_ACTIVE, what))).toMatchObject({ kind });
    }
  });

  it('gives unknown-result for a lost transport and unavailable for Unimplemented', async () => {
    serve(undefined, { pauseTimer: lost(Code.Unavailable), resumeTimer: lost(Code.Unimplemented) });
    expect(await changeTimerAction(change(ID_ACTIVE, 'pause'))).toMatchObject({ kind: 'unknown-result' });
    expect(await changeTimerAction(change(ID_PAUSED, 'resume'))).toMatchObject({ kind: 'unavailable' });
  });

  it('drops the note of an admin answer of a leaky host', async () => {
    serve(operatedInbox({ access: InboxAccess.ADMIN }), {}, { leakyTimers: true });
    const result = await changeTimerAction(change(ID_ACTIVE, 'pause'));
    expect(result).toMatchObject({ kind: 'changed', timer: { note: null, failure: null, privateState: 'owner-only' } });
    expect(JSON.stringify(result)).not.toContain('SECRET');
  });

  it('gives the note to the owner', async () => {
    serve();
    expect(await changeTimerAction(change(ID_ACTIVE, 'pause'))).toMatchObject({ kind: 'changed', timer: { note: 'NOTE-SECRET-4711' } });
  });

  it('gives unknown-result for an answer with another timer id', async () => {
    serve(undefined, { pauseTimer: () => ({ timer: { timerId: ID_OTHER, status: TimerStatus.PAUSED }, access: InboxAccess.OWNER }) });
    expect(await changeTimerAction(change(ID_ACTIVE, 'pause'))).toEqual({ kind: 'unknown-result', correlationId: null });
  });

  it('gives unknown-result for an answer with no timer', async () => {
    serve(undefined, { pauseTimer: () => ({ access: InboxAccess.OWNER }) });
    expect(await changeTimerAction(change(ID_ACTIVE, 'pause'))).toEqual({ kind: 'unknown-result', correlationId: null });
  });

  it.each([
    ['a timer id that is not a UUID', { ...change(ID_ACTIVE, 'pause'), timerId: 'not-a-uuid' }],
    ['a change word delete', { ...change(ID_ACTIVE, 'pause'), change: 'delete' }],
    ['an inbox PRN of junk', { ...change(ID_ACTIVE, 'pause'), inboxPrn: 'junk' }],
    ['no object', null],
    ['a timer id that is a number', { ...change(ID_ACTIVE, 'pause'), timerId: 7 }],
  ])('makes no call for %s', async (_name, input) => {
    serve();
    expect(await changeTimerAction(input as never)).toEqual({ kind: 'forbidden' });
    expect(operatorMethods(env)).toEqual([]);
  });
});

describe('listTimersAction', () => {
  it('lists the live timers and the failed timers', async () => {
    serve(undefined, {}, { timers: [...SEEDS, FAILED].map((seed) => ({ inboxPrn: INBOX_PRN, seed })) });
    const live = await listTimersAction(list);
    expect(live).toMatchObject({ kind: 'ok', nextPageToken: '' });
    expect(live.kind === 'ok' && live.list.timers.map((timer) => timer.timerId)).toEqual([ID_SCHEDULE, ID_PAUSED, ID_ACTIVE]);
    const failed = await listTimersAction({ ...list, filter: 'failed' });
    expect(failed.kind === 'ok' && failed.list.timers.map((timer) => timer.timerId)).toEqual([ID_OTHER]);
    expect(calls('ListTimers')).toHaveLength(2);
  });

  it('the list never gives unknown-result', async () => {
    for (const [reason, code] of [
      ['store-unavailable', Code.Unavailable],
      ['internal', Code.Internal],
    ] as const) {
      serve(undefined, { listTimers: fail(reason, code) });
      expect(await listTimersAction(list)).toMatchObject({ kind: 'unavailable' });
    }
    serve(undefined, { listTimers: lost(Code.Unavailable) });
    expect(await listTimersAction(list)).toMatchObject({ kind: 'unavailable' });
  });

  it('invalid-cursor gives bad-token', async () => {
    serve();
    expect(await listTimersAction({ ...list, pageToken: 'v2.abc.1' })).toEqual({ kind: 'bad-token' });
  });

  it.each(rows)('maps %s to a failure', async (reason, code, expected) => {
    serve(undefined, { listTimers: fail(reason, code) });
    expect(await listTimersAction(list)).toEqual(expected);
  });

  it.each([
    ['a filter all', { ...list, filter: 'all' }],
    ['an inbox PRN of junk', { ...list, inboxPrn: 'junk' }],
    ['a token that is a number', { ...list, pageToken: 7 }],
    ['no object', null],
  ])('makes no call for %s', async (_name, input) => {
    serve();
    expect(await listTimersAction(input as never)).toEqual({ kind: 'forbidden' });
    expect(operatorMethods(env)).toEqual([]);
  });

  it('asks for one page of the page size, with the filter', async () => {
    serve();
    await listTimersAction({ ...list, filter: 'failed' });
    expect(calls('ListTimers')[0]).toMatchObject({ inboxPrn: INBOX_PRN, pageSize: 50, pageToken: '' });
  });
});

describe('privacy and the session', () => {
  it('carries no host message, note or failure text in any result, and logs none', async () => {
    const lines: string[] = [];
    const capture = (chunk: unknown): boolean => {
      lines.push(String(chunk));
      return true;
    };
    vi.spyOn(process.stdout, 'write').mockImplementation(capture);
    vi.spyOn(process.stderr, 'write').mockImplementation(capture);
    const results: unknown[] = [];
    for (const [reason, code] of [...rows, ['store-unavailable', Code.Unavailable], ['internal', Code.Internal]] as const) {
      const failing = fail(reason, code);
      serve(undefined, { pauseTimer: failing, resumeTimer: failing, cancelTimer: failing, listTimers: failing });
      results.push(
        await changeTimerAction(change(ID_ACTIVE, 'pause')),
        await changeTimerAction(change(ID_PAUSED, 'resume')),
        await changeTimerAction(change(ID_ACTIVE, 'cancel')),
        await listTimersAction(list),
      );
    }
    serve(undefined, { pauseTimer: lost(Code.Unavailable) });
    results.push(await changeTimerAction(change(ID_ACTIVE, 'pause')));
    expect(JSON.stringify(results)).not.toMatch(/MARKER|SECRET/);
    const log = lines.join('');
    expect(log).toContain('agents.call_failed');
    expect(log).toContain('PauseTimer');
    expect(log).not.toMatch(/HOST-MESSAGE|SECRET|0190a1f0/);
  });

  it('no session gives relogin and no call', async () => {
    const { resetNextHeaders } = await import('../support/next-headers');
    resetNextHeaders();
    serve();
    expect(await listTimersAction(list)).toEqual({ kind: 'relogin' });
    expect(await changeTimerAction(change(ID_ACTIVE, 'pause'))).toEqual({ kind: 'relogin' });
    expect(operatorMethods(env)).toEqual([]);
  });
});
