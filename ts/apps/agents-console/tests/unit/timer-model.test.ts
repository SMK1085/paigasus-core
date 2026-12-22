// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import type { TimerView } from '../../lib/operator-view';
import { accessOf } from '../../lib/operator-view';
import { InboxAccess } from '@paigasus/sdk/agents';
import { rowActions, timeLines } from '../../app/_components/timer-model';

const at = (text: string): TimerView['nextFireAt'] => ({ iso: '2026-12-22T08:00:00Z', text, zone: 'own' });

function view(over: Partial<TimerView> = {}): TimerView {
  return {
    timerId: '0190a1e1-0000-7000-8000-000000000001',
    kind: 'follow-up',
    status: 'active',
    cron: null,
    tz: null,
    createdAt: at('2026-12-01 08:00 UTC'),
    scheduledAt: at('2026-12-22 08:00 UTC'),
    nextFireAt: at('2026-12-22 08:00 UTC'),
    lastFiredAt: null,
    fireCount: 0,
    fireAttempts: 0,
    zoneFallback: false,
    backOff: false,
    duePast: false,
    privateState: 'visible',
    note: null,
    failure: null,
    ...over,
  };
}

const owner = { archived: false, access: accessOf(InboxAccess.OWNER) };

describe('rowActions', () => {
  it('gives an active timer pause and cancel', () => {
    expect(rowActions(view({ status: 'active' }), owner)).toEqual(['pause', 'cancel']);
  });
  it('gives a paused timer resume and cancel', () => {
    expect(rowActions(view({ status: 'paused' }), owner)).toEqual(['resume', 'cancel']);
  });
  it.each(['done', 'cancelled', 'failed', 'unknown'] as const)('gives a %s timer no action', (status) => {
    expect(rowActions(view({ status }), owner)).toEqual([]);
  });
  it('gives no action for an archived agent', () => {
    expect(rowActions(view({ status: 'active' }), { ...owner, archived: true })).toEqual([]);
  });
  it('gives no action for an unknown access', () => {
    expect(rowActions(view({ status: 'active' }), { archived: false, access: accessOf(InboxAccess.UNSPECIFIED) })).toEqual([]);
  });
  it('gives an admin the same actions as the owner', () => {
    expect(rowActions(view({ status: 'paused' }), { archived: false, access: accessOf(InboxAccess.ADMIN) })).toEqual(['resume', 'cancel']);
  });
});

describe('timeLines', () => {
  const schedule = { kind: 'schedule', cron: '0 9 * * *', tz: 'Europe/Berlin', fireCount: 14 } as const;

  it('shows the next fire of an active schedule and its fire count', () => {
    expect(timeLines(view({ ...schedule, nextFireAt: at('2026-12-22 09:00 Europe/Berlin') }))).toEqual(['Next 2026-12-22 09:00 Europe/Berlin', 'Fired 14 times']);
  });
  it('shows the next fire of an active follow-up', () => {
    expect(timeLines(view())).toEqual(['Next 2026-12-22 08:00 UTC']);
  });
  it('shows the slot and the retry time of a back-off', () => {
    expect(timeLines(view({ backOff: true, scheduledAt: at('2026-12-22 08:00 UTC'), nextFireAt: at('2026-12-22 08:10 UTC') }))).toEqual(['Slot 2026-12-22 08:00 UTC. Retry at 2026-12-22 08:10 UTC.']);
  });
  it('shows the due time of a paused follow-up', () => {
    expect(timeLines(view({ status: 'paused' }))).toEqual(['Due 2026-12-22 08:00 UTC']);
  });
  it('adds the fire-at-once line to a paused follow-up that is due', () => {
    expect(timeLines(view({ status: 'paused', duePast: true }))).toEqual(['Due 2026-12-22 08:00 UTC', 'It fires at once when you resume it.']);
  });
  it('shows the resume rule of a paused schedule', () => {
    expect(timeLines(view({ ...schedule, status: 'paused', fireCount: 1 }))).toEqual(['Paused. It fires at the first slot after a resume.', 'Fired 1 times']);
  });
  it('shows the due time and the tries of a failed timer', () => {
    expect(timeLines(view({ status: 'failed', fireAttempts: 5 }))).toEqual(['Due 2026-12-22 08:00 UTC', 'Tried 5 times']);
  });
  it('adds the zone fallback note to a schedule', () => {
    expect(timeLines(view({ ...schedule, zoneFallback: true, fireCount: 0 }))).toEqual(['Next 2026-12-22 08:00 UTC', 'Fired 0 times', 'The console does not know this zone. The times are in UTC.']);
  });
  it('an unknown status has no action and no time line', () => {
    const unknown = view({ status: 'unknown' });
    expect(rowActions(unknown, owner)).toEqual([]);
    expect(timeLines(unknown)).toEqual([]);
  });
});
