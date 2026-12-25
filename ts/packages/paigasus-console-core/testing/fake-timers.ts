// SPDX-License-Identifier: Apache-2.0
//
// The agent timers of ONE inbox, with the rules of the real host (SMA-963): pause, resume and cancel of
// an operator. The fake agent host of the app tests, the dev world and the e2e world share it, so the
// three cannot drift apart.
//
// WHAT IT KNOWS. The status rules of the three changes and the resume rules of a follow-up and a
// schedule. WHAT IT DOES NOT KNOW. Cron. The next slots of a schedule are data (ADR-0005): a resume
// takes the first listed slot after the clock of the fake. Access and archive: the caller checks them
// first, as `fake-memory.ts` does. An error message holds no id, note or failure text.
//
// It imports NO `server-only` module, for the reason fake-agents.ts gives.
import type { MessageInitShape } from '@bufbuild/protobuf';
import { Code } from '@connectrpc/connect';
import { InboxAccess, type OperatorTimerSchema, TimerKind, TimerStatus } from '@paigasus/proto/agents';
import { agentsError } from './fake-agents';

type TimerInit = MessageInitShape<typeof OperatorTimerSchema>;
type SeedStatus = 'active' | 'paused' | 'done' | 'cancelled' | 'failed';

/** One timer. Seconds are bigint, as the proto Timestamp. */
export type FakeTimerSeed = {
  readonly timerId: string;
  readonly kind: 'follow-up' | 'schedule';
  /** The default is `active`. */
  readonly status?: SeedStatus;
  readonly createdAt: bigint;
  readonly scheduledAt: bigint;
  /** The default is `scheduledAt`. A value after it is a back-off. */
  readonly nextFireAt?: bigint;
  readonly lastFiredAt?: bigint;
  readonly fireCount?: number;
  readonly fireAttempts?: number;
  /** A schedule only. */
  readonly cron?: string;
  readonly tz?: string;
  /** The next slots of a schedule, ascending. A resume takes the first slot after `now`. Empty: the resume fails. */
  readonly slots?: readonly bigint[];
  readonly note?: string;
  readonly failure?: string;
};

export type FakeTimers = {
  /** Newest first by (createdAt, timerId). `live` is active and paused. */
  list(filter: 'live' | 'failed'): TimerInit[];
  /** Each throws the answer of the host: `not-found` (NotFound) or `timer-not-active` (FailedPrecondition). */
  pause(timerId: string): TimerInit;
  resume(timerId: string): TimerInit;
  cancel(timerId: string): TimerInit;
  /** A fire as the scheduler makes it: a follow-up becomes done; a schedule moves to its next slot. */
  fire(timerId: string): void;
  setNow(seconds: bigint): void;
  /** A copy of the rows, for a test. */
  rows(): readonly FakeTimerSeed[];
};

const STATUS: Record<SeedStatus, TimerStatus> = {
  active: TimerStatus.ACTIVE,
  paused: TimerStatus.PAUSED,
  done: TimerStatus.DONE,
  cancelled: TimerStatus.CANCELLED,
  failed: TimerStatus.FAILED,
};

const SCHEDULE_FAILURE = 'the schedule cannot be computed';

const notFound = (): never => {
  throw agentsError(Code.NotFound, 'not-found', 'the resource does not exist');
};
const notActive = (): never => {
  throw agentsError(Code.FailedPrecondition, 'timer-not-active', 'the timer is not in a status that allows this change');
};

const stamp = (seconds: bigint): { seconds: bigint; nanos: number } => ({ seconds, nanos: 0 });

function messageOf(row: FakeTimerSeed): TimerInit {
  return {
    timerId: row.timerId,
    kind: row.kind === 'schedule' ? TimerKind.SCHEDULE : TimerKind.FOLLOW_UP,
    status: STATUS[row.status ?? 'active'],
    createdAt: stamp(row.createdAt),
    scheduledAt: stamp(row.scheduledAt),
    nextFireAt: stamp(row.nextFireAt ?? row.scheduledAt),
    lastFiredAt: row.lastFiredAt === undefined ? undefined : stamp(row.lastFiredAt),
    fireCount: BigInt(row.fireCount ?? 0),
    fireAttempts: row.fireAttempts ?? 0,
    cron: row.cron,
    tz: row.tz,
    note: row.note,
    failure: row.failure,
  };
}

export function createFakeTimers(seeds: readonly FakeTimerSeed[], now: bigint): FakeTimers {
  const store = new Map<string, FakeTimerSeed>(seeds.map((seed) => [seed.timerId, { ...seed }]));
  let clock = now;
  const statusOf = (row: FakeTimerSeed): SeedStatus => row.status ?? 'active';
  const get = (timerId: string): FakeTimerSeed => store.get(timerId) ?? notFound();
  const firstSlotAfter = (row: FakeTimerSeed, after: bigint): bigint | undefined => (row.slots ?? []).find((slot) => slot > after);
  const put = (row: FakeTimerSeed): TimerInit => {
    store.set(row.timerId, row);
    return messageOf(row);
  };
  const failed = (row: FakeTimerSeed): FakeTimerSeed => ({ ...row, status: 'failed', failure: SCHEDULE_FAILURE });

  return {
    list: (filter) =>
      [...store.values()]
        .filter((row) => (filter === 'live' ? ['active', 'paused'].includes(statusOf(row)) : statusOf(row) === 'failed'))
        .sort((a, b) => (a.createdAt === b.createdAt ? (a.timerId < b.timerId ? 1 : -1) : a.createdAt < b.createdAt ? 1 : -1))
        .map(messageOf),
    pause: (timerId) => {
      const row = get(timerId);
      if (statusOf(row) !== 'active') notActive();
      return put({ ...row, status: 'paused' });
    },
    resume: (timerId) => {
      const row = get(timerId);
      if (statusOf(row) !== 'paused') notActive();
      const resumed: FakeTimerSeed = { ...row, status: 'active', fireAttempts: 0 };
      if (row.kind === 'follow-up') return put({ ...resumed, nextFireAt: row.scheduledAt });
      if ((row.nextFireAt ?? row.scheduledAt) > clock) return put(resumed);
      const slot = firstSlotAfter(row, clock);
      return put(slot === undefined ? failed(resumed) : { ...resumed, scheduledAt: slot, nextFireAt: slot });
    },
    cancel: (timerId) => {
      const row = get(timerId);
      if (!['active', 'paused'].includes(statusOf(row))) notActive();
      return put({ ...row, status: 'cancelled' });
    },
    fire: (timerId) => {
      const row = get(timerId);
      if (statusOf(row) !== 'active') return;
      const fired: FakeTimerSeed = { ...row, lastFiredAt: clock, fireCount: (row.fireCount ?? 0) + 1, fireAttempts: 0 };
      if (row.kind === 'follow-up') {
        put({ ...fired, status: 'done' });
        return;
      }
      const due = row.nextFireAt ?? row.scheduledAt;
      const slot = firstSlotAfter(row, due > clock ? due : clock);
      put(slot === undefined ? failed(fired) : { ...fired, scheduledAt: slot, nextFireAt: slot });
    },
    setNow: (seconds) => {
      clock = seconds;
    },
    rows: () => [...store.values()].map((row) => ({ ...row })),
  };
}

/** The view of the host for one access: no note and no failure unless the access sees private fields. */
export function timerFor(timer: TimerInit, access: InboxAccess, leaky = false): TimerInit {
  if (leaky || access === InboxAccess.OWNER || access === InboxAccess.ADMIN_SERVICE_ACCOUNT) return timer;
  const hidden: TimerInit = { ...timer };
  delete hidden.note;
  delete hidden.failure;
  return hidden;
}
