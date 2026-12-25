// SPDX-License-Identifier: Apache-2.0
//
// The timer fake follows the rules of the host for pause, resume and cancel (SMA-963). It computes no cron:
// the slots of a schedule are data.
import { Code, ConnectError } from '@connectrpc/connect';
import { describe, expect, it } from 'vitest';
import { createFakeTimers, InboxAccess, timerFor, TimerKind, TimerStatus, type FakeTimerSeed } from '../../testing/index';

type Answer = { code: Code; reason: string };

function answer(fn: () => unknown): Answer {
  try {
    fn();
  } catch (error) {
    const e = ConnectError.from(error);
    return { code: e.code, reason: (e.details[0] as unknown as { value: { reason: string } }).value.reason };
  }
  throw new Error('no error');
}

const NOW = 1797940800n;
const followUp = (over: Partial<FakeTimerSeed> = {}): FakeTimerSeed => ({ timerId: 'f1', kind: 'follow-up', createdAt: 1797900000n, scheduledAt: 1797950000n, ...over });
const schedule = (over: Partial<FakeTimerSeed> = {}): FakeTimerSeed => ({
  timerId: 's1',
  kind: 'schedule',
  createdAt: 1797800000n,
  scheduledAt: 1797926400n,
  cron: '0 9 * * *',
  tz: 'Europe/Berlin',
  slots: [1797926400n, 1798012800n],
  ...over,
});
const row = (timers: ReturnType<typeof createFakeTimers>, id: string): FakeTimerSeed => {
  const found = timers.rows().find((r) => r.timerId === id);
  if (found === undefined) throw new Error('no row');
  return found;
};

describe('createFakeTimers', () => {
  it('pauses an active timer and refuses a second pause with timer-not-active', () => {
    const timers = createFakeTimers([followUp()], NOW);
    expect(timers.pause('f1')).toMatchObject({ timerId: 'f1', status: TimerStatus.PAUSED });
    expect(answer(() => timers.pause('f1'))).toEqual({ code: Code.FailedPrecondition, reason: 'timer-not-active' });
  });

  it('resumes a schedule to the first fixed slot after now, and a missed slot does not fire', () => {
    const timers = createFakeTimers([schedule({ nextFireAt: 1797926400n })], NOW);
    timers.pause('s1');
    const resumed = timers.resume('s1');
    expect(resumed).toMatchObject({ status: TimerStatus.ACTIVE, fireAttempts: 0 });
    const after = row(timers, 's1');
    expect(after.nextFireAt).toBe(1798012800n);
    expect(after.scheduledAt).toBe(1798012800n);
    expect(after.fireAttempts).toBe(0);
    expect(after.fireCount ?? 0).toBe(0);
    expect(after.lastFiredAt).toBeUndefined();
  });

  it('keeps the next slot of a schedule that is still in the future', () => {
    const timers = createFakeTimers([schedule({ nextFireAt: 1798012800n, fireAttempts: 2 })], NOW);
    timers.pause('s1');
    timers.resume('s1');
    const after = row(timers, 's1');
    expect(after.nextFireAt).toBe(1798012800n);
    expect(after.scheduledAt).toBe(1797926400n);
    expect(after.fireAttempts).toBe(0);
  });

  it('a resume of a schedule with no slot after now gives failed', () => {
    const timers = createFakeTimers([schedule({ nextFireAt: 1797926400n, slots: [1797926400n] })], NOW);
    timers.pause('s1');
    expect(timers.resume('s1')).toMatchObject({ status: TimerStatus.FAILED, failure: 'the schedule cannot be computed' });
    expect(row(timers, 's1')).toMatchObject({ status: 'failed', failure: 'the schedule cannot be computed' });
  });

  it('a resume of a past follow-up keeps its time', () => {
    const timers = createFakeTimers([followUp({ scheduledAt: 1797930000n, nextFireAt: 1797935000n, fireAttempts: 3 })], NOW);
    timers.pause('f1');
    timers.resume('f1');
    const after = row(timers, 'f1');
    expect(after.scheduledAt).toBe(1797930000n);
    expect(after.nextFireAt).toBe(after.scheduledAt);
    expect(after.fireAttempts).toBe(0);
  });

  it('cancels active and paused timers and refuses failed, done and cancelled', () => {
    const timers = createFakeTimers(
      [
        followUp({ timerId: 'a' }),
        followUp({ timerId: 'p', status: 'paused' }),
        followUp({ timerId: 'f', status: 'failed' }),
        followUp({ timerId: 'd', status: 'done' }),
        followUp({ timerId: 'c', status: 'cancelled' }),
      ],
      NOW,
    );
    expect(timers.cancel('a')).toMatchObject({ status: TimerStatus.CANCELLED });
    expect(timers.cancel('p')).toMatchObject({ status: TimerStatus.CANCELLED });
    for (const id of ['f', 'd', 'c', 'a']) expect(answer(() => timers.cancel(id))).toEqual({ code: Code.FailedPrecondition, reason: 'timer-not-active' });
  });

  it('refuses pause and resume of a timer in the wrong status', () => {
    const timers = createFakeTimers([followUp({ timerId: 'a' }), followUp({ timerId: 'd', status: 'done' })], NOW);
    expect(answer(() => timers.resume('a'))).toEqual({ code: Code.FailedPrecondition, reason: 'timer-not-active' });
    expect(answer(() => timers.pause('d'))).toEqual({ code: Code.FailedPrecondition, reason: 'timer-not-active' });
  });

  it('an unknown id gives not-found', () => {
    const timers = createFakeTimers([followUp()], NOW);
    for (const change of ['pause', 'resume', 'cancel'] as const) expect(answer(() => timers[change]('nope'))).toEqual({ code: Code.NotFound, reason: 'not-found' });
  });

  it('lists newest first, live and failed apart', () => {
    const timers = createFakeTimers(
      [
        followUp({ timerId: 'old', createdAt: 100n }),
        followUp({ timerId: 'b', createdAt: 300n }),
        followUp({ timerId: 'a', createdAt: 300n, status: 'paused' }),
        followUp({ timerId: 'bad', createdAt: 200n, status: 'failed', failure: 'boom' }),
        followUp({ timerId: 'done', createdAt: 400n, status: 'done' }),
        followUp({ timerId: 'gone', createdAt: 500n, status: 'cancelled' }),
      ],
      NOW,
    );
    expect(timers.list('live').map((t) => t.timerId)).toEqual(['b', 'a', 'old']);
    expect(timers.list('failed').map((t) => t.timerId)).toEqual(['bad']);
  });

  it('a fire makes a follow-up done and moves a schedule to its next slot', () => {
    const timers = createFakeTimers([followUp(), schedule({ slots: [1797926400n, 1798012800n, 1798099200n] })], NOW);
    timers.setNow(1798012900n);
    timers.fire('f1');
    timers.fire('s1');
    expect(row(timers, 'f1')).toMatchObject({ status: 'done', fireCount: 1, lastFiredAt: 1798012900n });
    expect(row(timers, 's1')).toMatchObject({ fireCount: 1, nextFireAt: 1798099200n, scheduledAt: 1798099200n });
  });

  it('timerFor drops the note and the failure for ADMIN, keeps them for OWNER and ADMIN_SERVICE_ACCOUNT, and keeps them with leaky', () => {
    const timer = { timerId: 't', note: 'a note', failure: 'a failure' };
    expect(timerFor(timer, InboxAccess.ADMIN)).toEqual({ timerId: 't' });
    expect('note' in timerFor(timer, InboxAccess.ADMIN)).toBe(false);
    expect(timerFor(timer, InboxAccess.OWNER)).toEqual(timer);
    expect(timerFor(timer, InboxAccess.ADMIN_SERVICE_ACCOUNT)).toEqual(timer);
    expect(timerFor(timer, InboxAccess.ADMIN, true)).toEqual(timer);
  });

  it('maps the kind of a seed', () => {
    const timers = createFakeTimers([followUp(), schedule()], NOW);
    expect(timers.list('live').map((t) => t.kind)).toEqual(expect.arrayContaining([TimerKind.FOLLOW_UP, TimerKind.SCHEDULE]));
  });
});
