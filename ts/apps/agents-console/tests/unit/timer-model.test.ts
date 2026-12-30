// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import type { TimerView } from '../../lib/operator-view';
import { accessOf } from '../../lib/operator-view';
import { InboxAccess } from '@paigasus/sdk/agents';
import { needsReload, newAskTracker, nextHrefOf, panelReducer, rowActions, timeLines, type PanelState } from '../../app/_components/timer-model';
import type { TimerChangeResult, TimerListResult } from '../../app/(console)/orgs/[org]/inboxes/[inbox]/timer-state';

const at = (text: string): TimerView['nextFireAt'] => ({ iso: '2026-12-22T08:00:00Z', text, zone: 'own' });

function view(over: Partial<TimerView> = {}): TimerView {
  return {
    timerId: '0190a1e1-0000-7000-8000-000000000001',
    kind: 'follow-up',
    status: 'active',
    cron: null,
    tz: null,
    createdAt: at('1 Dec 2026, 08:00 UTC'),
    scheduledAt: at('22 Dec 2026, 08:00 UTC'),
    nextFireAt: at('22 Dec 2026, 08:00 UTC'),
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
    expect(timeLines(view())).toEqual(['Next 22 Dec 2026, 08:00 UTC']);
  });
  it('shows the slot and the retry time of a back-off', () => {
    expect(timeLines(view({ backOff: true, scheduledAt: at('22 Dec 2026, 08:00 UTC'), nextFireAt: at('22 Dec 2026, 08:10 UTC') }))).toEqual([
      'Slot 22 Dec 2026, 08:00 UTC. Retry at 22 Dec 2026, 08:10 UTC.',
    ]);
  });
  it('shows the due time of a paused follow-up', () => {
    expect(timeLines(view({ status: 'paused' }))).toEqual(['Due 22 Dec 2026, 08:00 UTC']);
  });
  it('adds the fire-at-once line to a paused follow-up that is due', () => {
    expect(timeLines(view({ status: 'paused', duePast: true }))).toEqual(['Due 22 Dec 2026, 08:00 UTC', 'It fires at once when you resume it.']);
  });
  it('shows the resume rule of a paused schedule', () => {
    expect(timeLines(view({ ...schedule, status: 'paused', fireCount: 1 }))).toEqual(['Paused. It fires at the first slot after a resume.', 'Fired 1 times']);
  });
  it('shows the due time and the tries of a failed timer', () => {
    expect(timeLines(view({ status: 'failed', fireAttempts: 5 }))).toEqual(['Due 22 Dec 2026, 08:00 UTC', 'Tried 5 times']);
  });
  it('adds the zone fallback note to a schedule', () => {
    expect(timeLines(view({ ...schedule, zoneFallback: true, fireCount: 0 }))).toEqual(['Next 22 Dec 2026, 08:00 UTC', 'Fired 0 times', 'The console does not know this zone. The times are in UTC.']);
  });
  it('an unknown status has no action and no time line', () => {
    const unknown = view({ status: 'unknown' });
    expect(rowActions(unknown, owner)).toEqual([]);
    expect(timeLines(unknown)).toEqual([]);
  });
});

const A = view({ timerId: 'a', status: 'active' });
const B = view({ timerId: 'b', status: 'active' });
const start: PanelState = {
  timers: [A, B],
  busy: null,
  seq: 0,
  notice: null,
  reloading: false,
  changedAt: 0,
  access: accessOf(InboxAccess.OWNER),
  nextPageToken: '',
  rowSeq: {},
  listedAtSeq: 0,
  archived: false,
  wholeAt: 0,
  rowAt: {},
};
const changed = (timer: TimerView, change: 'pause' | 'resume' | 'cancel'): TimerChangeResult => ({ kind: 'changed', change, timer });

describe('panelReducer', () => {
  it('a change answer replaces only its row', () => {
    const sent = panelReducer(start, { type: 'sent', timerId: 'a' });
    expect(sent.busy).toBe('a');
    expect(sent.seq).toBe(1);
    const paused = view({ timerId: 'a', status: 'paused' });
    const next = panelReducer(sent, { type: 'answered', seq: 1, result: changed(paused, 'pause') });
    expect(next.timers).toEqual([paused, B]);
    expect(next.busy).toBeNull();
    expect(next.notice).toEqual({ kind: 'changed', change: 'pause', status: 'paused' });
  });

  it('a late answer of an old seq is dropped when a newer change answer touched its row', () => {
    const paused = view({ timerId: 'a', status: 'paused' });
    const cancelled = view({ timerId: 'a', status: 'cancelled' });
    const second = panelReducer(panelReducer(start, { type: 'sent', timerId: 'a' }), { type: 'sent', timerId: 'a' });
    const answered = panelReducer(second, { type: 'answered', seq: 2, result: changed(cancelled, 'cancel') });
    const next = panelReducer(answered, { type: 'answered', seq: 1, result: changed(paused, 'pause') });
    expect(next).toBe(answered);
    expect(panelReducer(second, { type: 'elapsed', seq: 1 })).toBe(second);
  });

  it('a late answer of an old seq for another row updates its own row and keeps busy', () => {
    const paused = view({ timerId: 'a', status: 'paused' });
    const first = panelReducer(start, { type: 'sent', timerId: 'a' });
    const elapsed = panelReducer(first, { type: 'elapsed', seq: 1 });
    expect(elapsed.notice).toEqual({ kind: 'unknown-result', correlationId: null });
    const second = panelReducer(elapsed, { type: 'sent', timerId: 'b' });
    // The unknown result of the first send keeps its Load the list prompt while the second send runs.
    expect(second.notice).toEqual({ kind: 'unknown-result', correlationId: null });
    const next = panelReducer(second, { type: 'answered', seq: 1, at: 1, result: changed(paused, 'pause') });
    expect(next.timers).toEqual([paused, B]);
    expect(next.busy).toBe('b');
    expect(next.seq).toBe(2);
    expect(next.notice).toEqual({ kind: 'changed', change: 'pause', status: 'paused' });
    // A late not-active answer of an old seq is still dropped.
    expect(panelReducer(second, { type: 'answered', seq: 1, result: { kind: 'not-active' } })).toBe(second);
  });

  it('a late answer of an old seq is dropped when a list read replaced the rows after its send', () => {
    const paused = view({ timerId: 'a', status: 'paused' });
    const first = panelReducer(start, { type: 'sent', timerId: 'a' });
    const second = panelReducer(first, { type: 'sent', timerId: 'b' });
    const answered = panelReducer(second, { type: 'answered', seq: 2, at: 1, result: changed(view({ timerId: 'b', status: 'paused' }), 'pause') });
    const listed = panelReducer(answered, {
      type: 'listed',
      seq: 2,
      startedAt: 2,
      cause: 'asked',
      result: { kind: 'ok', list: { timers: [A, B], access: accessOf(InboxAccess.OWNER) }, nextPageToken: '' },
    });
    const next = panelReducer(listed, { type: 'answered', seq: 1, at: 3, result: changed(paused, 'pause') });
    expect(next).toBe(listed);
  });

  it('elapsed gives unknown-result and the late answer still replaces the row', () => {
    const sent = panelReducer(start, { type: 'sent', timerId: 'a' });
    const late = panelReducer(sent, { type: 'elapsed', seq: 1 });
    expect(late.busy).toBeNull();
    expect(late.notice).toEqual({ kind: 'unknown-result', correlationId: null });
    const paused = view({ timerId: 'a', status: 'paused' });
    const next = panelReducer(late, { type: 'answered', seq: 1, result: changed(paused, 'pause') });
    expect(next.timers).toEqual([paused, B]);
    expect(next.notice).toEqual({ kind: 'changed', change: 'pause', status: 'paused' });
  });

  it('not-active and not-found ask for a reload, and the list replaces the rows with the notice', () => {
    expect(needsReload({ kind: 'not-active' })).toBe(true);
    expect(needsReload({ kind: 'not-found' })).toBe(true);
    expect(needsReload({ kind: 'unknown-result', correlationId: null })).toBe(false);
    expect(needsReload({ kind: 'forbidden' })).toBe(false);
    const sent = panelReducer(start, { type: 'sent', timerId: 'a' });
    const answered = panelReducer(sent, { type: 'answered', seq: 1, result: { kind: 'not-active' } });
    expect(answered.busy).toBe('a');
    const fresh = view({ timerId: 'a', status: 'done' });
    const listed = panelReducer(answered, {
      type: 'listed',
      seq: 1,
      cause: 'not-active',
      result: { kind: 'ok', list: { timers: [fresh], access: accessOf(InboxAccess.OWNER) }, nextPageToken: '' },
    });
    expect(listed.timers).toEqual([fresh]);
    expect(listed.busy).toBeNull();
    expect(listed.notice).toEqual({ kind: 'reloaded', cause: 'not-active' });
  });

  it('a resume that answers failed shows the row as failed with no action', () => {
    const sent = panelReducer({ ...start, timers: [view({ timerId: 'a', status: 'paused' })] }, { type: 'sent', timerId: 'a' });
    const failed = view({ timerId: 'a', status: 'failed', failure: 'no slot' });
    const next = panelReducer(sent, { type: 'answered', seq: 1, result: changed(failed, 'resume') });
    expect(next.timers[0]?.status).toBe('failed');
    expect(next.notice).toEqual({ kind: 'changed', change: 'resume', status: 'failed' });
    expect(rowActions(next.timers[0] as TimerView, owner)).toEqual([]);
  });

  it('agent-archived after the render keeps the rows and says why', () => {
    const sent = panelReducer(start, { type: 'sent', timerId: 'a' });
    const next = panelReducer(sent, { type: 'answered', seq: 1, result: { kind: 'archived' } });
    expect(next.timers).toEqual([A, B]);
    expect(next.busy).toBeNull();
    expect(next.notice).toEqual({ kind: 'archived' });
    expect(next.archived).toBe(true);
    for (const row of next.timers) expect(rowActions(row, { archived: next.archived, access: next.access })).toEqual([]);
  });

  it('a new render with archived false after an archived answer gives the actions back', () => {
    const archived = { ...start, archived: true };
    expect(panelReducer(archived, { type: 'rendered', timers: [A], archived: false }).archived).toBe(false);
    expect(panelReducer(archived, { type: 'rendered', timers: [A] }).archived).toBe(true);
  });

  it('a list read that began before a new render does not overwrite the rendered rows', () => {
    const rendered = panelReducer(start, { type: 'rendered', timers: [B], at: 5 });
    const old = panelReducer(rendered, { type: 'listed', seq: 0, startedAt: 4, cause: 'asked', result: okList([A]) });
    expect(old).toBe(rendered);
    const fresh = panelReducer(rendered, { type: 'listed', seq: 0, startedAt: 6, cause: 'asked', result: okList([A]) });
    expect(fresh.timers).toEqual([A]);
  });

  it('only the newest manual read owns the asking state', () => {
    const tracker = newAskTracker();
    const first = tracker.begin();
    const second = tracker.begin();
    expect(tracker.owns(first)).toBe(false);
    expect(tracker.owns(second)).toBe(true);
  });

  it('a failed reload keeps the rows and gives reload-failed', () => {
    const next = panelReducer(start, { type: 'listed', seq: 0, cause: 'not-found', result: { kind: 'unavailable', correlationId: null } });
    expect(next.timers).toEqual([A, B]);
    expect(next.notice).toEqual({ kind: 'reload-failed', correlationId: null });
    expect(panelReducer(start, { type: 'listed', seq: 0, cause: 'asked', result: { kind: 'bad-token' } }).notice).toEqual({ kind: 'bad-token' });
  });

  it('a list that the user asked for clears the notice', () => {
    const noisy = { ...start, notice: { kind: 'unknown-result', correlationId: null } } as const;
    const next = panelReducer(noisy, { type: 'listed', seq: 0, cause: 'asked', result: { kind: 'ok', list: { timers: [B], access: accessOf(InboxAccess.OWNER) }, nextPageToken: '' } });
    expect(next.timers).toEqual([B]);
    expect(next.notice).toBeNull();
  });

  it('a new render replaces the rows', () => {
    expect(panelReducer(start, { type: 'rendered', timers: [B] }).timers).toEqual([B]);
  });

  const okList = (timers: TimerView[]): TimerListResult => ({ kind: 'ok', list: { timers, access: accessOf(InboxAccess.OWNER) }, nextPageToken: '' });

  it('a stale not-active reload keeps busy and the newer row', () => {
    const first = panelReducer(start, { type: 'sent', timerId: 'a' });
    const elapsed = panelReducer(first, { type: 'elapsed', seq: 1 });
    const second = panelReducer(elapsed, { type: 'sent', timerId: 'b' });
    const stale = panelReducer(second, { type: 'listed', seq: 1, cause: 'not-active', result: okList([A, B]) });
    expect(stale).toBe(second);
    expect(stale.busy).toBe('b');
  });

  it('a Load the list read during an in-flight change does not re-enable the buttons', () => {
    const noisy = { ...start, notice: { kind: 'unknown-result', correlationId: null } } as const;
    const sent = panelReducer(noisy, { type: 'sent', timerId: 'a' });
    const next = panelReducer(sent, { type: 'listed', seq: 0, cause: 'asked', result: okList([A, B]) });
    expect(next.busy).toBe('a');
    expect(next.timers).toEqual([A, B]);
    expect(next).toBe(sent);
  });

  it('a list read that began before a late answer does not put the old row back', () => {
    const active = view({ timerId: 'a', status: 'active' });
    const paused = view({ timerId: 'a', status: 'paused' });
    const sent = panelReducer({ ...start, timers: [active, B] }, { type: 'sent', timerId: 'a' });
    const elapsed = panelReducer(sent, { type: 'elapsed', seq: 1 });
    // The read starts at clock 1. It read the row as active.
    const answered = panelReducer(elapsed, { type: 'answered', seq: 1, at: 2, result: changed(paused, 'pause') });
    expect(answered.timers[0]?.status).toBe('paused');
    const listed = panelReducer(answered, { type: 'listed', seq: 1, startedAt: 1, cause: 'asked', result: okList([active, B]) });
    expect(listed.timers[0]?.status).toBe('paused');
    expect(listed.notice).toEqual({ kind: 'changed', change: 'pause', status: 'paused' });
  });

  it('a list read that began after the answer still replaces the rows', () => {
    const paused = view({ timerId: 'a', status: 'paused' });
    const sent = panelReducer(start, { type: 'sent', timerId: 'a' });
    const answered = panelReducer(sent, { type: 'answered', seq: 1, at: 1, result: changed(paused, 'pause') });
    const listed = panelReducer(answered, { type: 'listed', seq: 1, startedAt: 2, cause: 'asked', result: okList([B]) });
    expect(listed.timers).toEqual([B]);
  });

  it('elapsed does not apply while the list reloads after a not-active answer', () => {
    const sent = panelReducer(start, { type: 'sent', timerId: 'a' });
    const answered = panelReducer(sent, { type: 'answered', seq: 1, result: { kind: 'not-active' } });
    expect(answered.reloading).toBe(true);
    const elapsed = panelReducer(answered, { type: 'elapsed', seq: 1 });
    expect(elapsed.notice).toBeNull();
    expect(elapsed.busy).toBe('a');
    const listed = panelReducer(elapsed, { type: 'listed', seq: 1, startedAt: 1, cause: 'not-active', result: okList([B]) });
    expect(listed.reloading).toBe(false);
    expect(listed.notice).toEqual({ kind: 'reloaded', cause: 'not-active' });
  });

  it('a failed reload keeps the correlation id of the list failure', () => {
    const next = panelReducer(start, { type: 'listed', seq: 0, cause: 'not-found', result: { kind: 'unavailable', correlationId: 'corr-9' } });
    expect(next.notice).toEqual({ kind: 'reload-failed', correlationId: 'corr-9' });
  });

  it('the access of the latest list answer replaces the access of the render', () => {
    const next = panelReducer(start, {
      type: 'listed',
      seq: 0,
      cause: 'asked',
      result: { kind: 'ok', list: { timers: [A], access: accessOf(InboxAccess.UNSPECIFIED) }, nextPageToken: '' },
    });
    expect(next.access.privateState).toBe('unknown');
    expect(rowActions(A, { archived: false, access: next.access })).toEqual([]);
  });

  it('a reload read that does not end gets its own deadline: busy clears and reload-failed shows', () => {
    const sent = panelReducer(start, { type: 'sent', timerId: 'a' });
    const answered = panelReducer(sent, { type: 'answered', seq: 1, result: { kind: 'not-active' } });
    const next = panelReducer(answered, { type: 'reloadElapsed', seq: 1 });
    expect(next.busy).toBeNull();
    expect(next.reloading).toBe(false);
    expect(next.notice).toEqual({ kind: 'reload-failed', correlationId: null });
    // A reload deadline of an old send, or with no reload, does nothing.
    expect(panelReducer(answered, { type: 'reloadElapsed', seq: 0 })).toBe(answered);
    expect(panelReducer(sent, { type: 'reloadElapsed', seq: 1 })).toBe(sent);
  });

  it('a late list answer after the reload deadline still replaces the rows', () => {
    const sent = panelReducer(start, { type: 'sent', timerId: 'a' });
    const answered = panelReducer(sent, { type: 'answered', seq: 1, result: { kind: 'not-active' } });
    const failed = panelReducer(answered, { type: 'reloadElapsed', seq: 1 });
    const late = panelReducer(failed, { type: 'listed', seq: 1, startedAt: 1, cause: 'not-active', result: okList([B]) });
    expect(late.timers).toEqual([B]);
    expect(late.notice).toEqual({ kind: 'reloaded', cause: 'not-active' });
  });

  it('an older list read does not overwrite the rows of a newer list read', () => {
    const newer = panelReducer(start, { type: 'listed', seq: 0, startedAt: 3, cause: 'not-active', result: okList([B]) });
    const older = panelReducer(newer, { type: 'listed', seq: 0, startedAt: 1, cause: 'asked', result: okList([A, B]) });
    expect(older).toBe(newer);
  });

  it('a Load the list read with no answer: askElapsed shows reload-failed and a late list still applies', () => {
    const failed = panelReducer(start, { type: 'askElapsed', seq: 0 });
    expect(failed.notice).toEqual({ kind: 'reload-failed', correlationId: null });
    expect(panelReducer(start, { type: 'askElapsed', seq: 5 })).toBe(start);
    const late = panelReducer(failed, { type: 'listed', seq: 0, startedAt: 1, cause: 'asked', result: okList([B]) });
    expect(late.timers).toEqual([B]);
    expect(late.notice).toBeNull();
  });

  it('keeps the next page token of the latest list answer and of a new render', () => {
    const withToken = (token: string): TimerListResult => ({ kind: 'ok', list: { timers: [A], access: accessOf(InboxAccess.OWNER) }, nextPageToken: token });
    const listed = panelReducer({ ...start, nextPageToken: 'old' }, { type: 'listed', seq: 0, startedAt: 1, cause: 'asked', result: withToken('new') });
    expect(listed.nextPageToken).toBe('new');
    expect(panelReducer(listed, { type: 'rendered', timers: [A], nextPageToken: 'r' }).nextPageToken).toBe('r');
    expect(panelReducer({ ...start, nextPageToken: 'old' }, { type: 'listed', seq: 0, cause: 'asked', result: { kind: 'unavailable', correlationId: null } }).nextPageToken).toBe('old');
  });

  it('builds the next link from the token', () => {
    expect(nextHrefOf('/p', '', { tab: 'timers' })).toBeNull();
    expect(nextHrefOf('/p', 'tok', { tab: 'timers', timers: 'live' })).toBe('/p?tab=timers&timers=live&pageToken=tok');
  });

  it('an asked list read that answers during an open change keeps busy and the guard', () => {
    const first = panelReducer(start, { type: 'sent', timerId: 'a' });
    const elapsed = panelReducer(first, { type: 'elapsed', seq: 1 });
    const second = panelReducer(elapsed, { type: 'sent', timerId: 'b' });
    const listed = panelReducer(second, { type: 'listed', seq: 2, startedAt: 1, cause: 'asked', result: okList([A, B]) });
    expect(listed.busy).toBe('b');
    expect(listed).toBe(second);
  });

  it('a late answer of an old seq for a row that is no longer on the page is dropped', () => {
    const first = panelReducer(start, { type: 'sent', timerId: 'a' });
    const second = panelReducer(first, { type: 'sent', timerId: 'b' });
    const gone = view({ timerId: 'gone', status: 'paused' });
    expect(panelReducer(second, { type: 'answered', seq: 1, at: 1, result: changed(gone, 'pause') })).toBe(second);
  });

  it('a render during a reload makes the reload answer stale and still ends the reload', () => {
    const sent = panelReducer(start, { type: 'sent', timerId: 'a' });
    const answered = panelReducer(sent, { type: 'answered', seq: 1, at: 1, result: { kind: 'not-active' } });
    expect(answered.reloading).toBe(true);
    const rendered = panelReducer(answered, { type: 'rendered', timers: [B], at: 3 });
    const listed = panelReducer(rendered, { type: 'listed', seq: 1, startedAt: 2, cause: 'not-active', result: okList([A]) });
    expect(listed.busy).toBeNull();
    expect(listed.reloading).toBe(false);
    expect(listed.timers).toEqual([B]);
    // The reload ended with no rows: the user still learns that the change was refused.
    expect(listed.notice).toEqual({ kind: 'not-active' });
  });
});

describe('the sweep of SMA-963', () => {
  const okList2 = (timers: TimerView[]): TimerListResult => ({ kind: 'ok', list: { timers, access: accessOf(InboxAccess.OWNER) }, nextPageToken: 'n' });

  // Item 1.
  it('a stale asked read applies its rows for the timers that no newer change answer touched', () => {
    const C = view({ timerId: 'c', status: 'active' });
    const base = { ...start, timers: [A, B, C] };
    const sent = panelReducer(base, { type: 'sent', timerId: 'a' });
    // The read starts at tick 1 and sees A active, B active and C changed by someone else (paused).
    const cPaused = view({ timerId: 'c', status: 'paused' });
    const aPaused = view({ timerId: 'a', status: 'paused' });
    const answered = panelReducer(sent, { type: 'answered', seq: 1, at: 2, result: changed(aPaused, 'pause') });
    const listed = panelReducer(answered, { type: 'listed', seq: 1, startedAt: 1, cause: 'asked', result: okList2([A, B, cPaused]) });
    // A is newer from the change answer. B stays. C comes from the read.
    expect(listed.timers).toEqual([aPaused, B, cPaused]);
    expect(listed.nextPageToken).toBe('n');
    expect(listed.busy).toBeNull();
    expect(listed.notice).toEqual({ kind: 'changed', change: 'pause', status: 'paused' });
  });

  it('a stale asked read that a render made stale is still dropped whole', () => {
    const rendered = panelReducer(start, { type: 'rendered', timers: [B], at: 5 });
    expect(panelReducer(rendered, { type: 'listed', seq: 0, startedAt: 4, cause: 'asked', result: okList2([A, B]) })).toBe(rendered);
  });

  it('a newer row that a stale asked read omits stays, at its place among its neighbours', () => {
    const C = view({ timerId: 'c', status: 'active' });
    const bPaused = view({ timerId: 'b', status: 'paused' });
    const sent = panelReducer({ ...start, timers: [A, B, C] }, { type: 'sent', timerId: 'b' });
    const answered = panelReducer(sent, { type: 'answered', seq: 1, at: 2, result: changed(bPaused, 'pause') });
    const listed = panelReducer(answered, { type: 'listed', seq: 1, startedAt: 1, cause: 'asked', result: okList2([A, C]) });
    expect(listed.timers).toEqual([A, bPaused, C]);
  });

  it('a merged asked read does not let an older read overwrite it', () => {
    const aPaused = view({ timerId: 'a', status: 'paused' });
    const sent = panelReducer(start, { type: 'sent', timerId: 'a' });
    const answered = panelReducer(sent, { type: 'answered', seq: 1, at: 3, result: changed(aPaused, 'pause') });
    const merged = panelReducer(answered, { type: 'listed', seq: 1, startedAt: 2, cause: 'asked', result: okList2([A, B]) });
    const older = panelReducer(merged, { type: 'listed', seq: 1, startedAt: 1, cause: 'asked', result: okList2([A]) });
    expect(older).toBe(merged);
  });

  // Item 2.
  it('a stale reload that a render ended shows the refusal notice', () => {
    const sent = panelReducer(start, { type: 'sent', timerId: 'a' });
    const answered = panelReducer(sent, { type: 'answered', seq: 1, at: 1, result: { kind: 'not-found' } });
    const rendered = panelReducer(answered, { type: 'rendered', timers: [B], at: 3 });
    const listed = panelReducer(rendered, { type: 'listed', seq: 1, startedAt: 2, cause: 'not-found', result: okList2([A]) });
    expect(listed.reloading).toBe(false);
    expect(listed.busy).toBeNull();
    expect(listed.timers).toEqual([B]);
    expect(listed.notice).toEqual({ kind: 'not-found' });
  });

  // Item 3.
  it.each([{ kind: 'relogin' }, { kind: 'bad-token' }] as const)('a stale %s list result still shows its notice and keeps the rows', (result) => {
    const rendered = panelReducer(start, { type: 'rendered', timers: [B], at: 5 });
    const listed = panelReducer(rendered, { type: 'listed', seq: 0, startedAt: 4, cause: 'asked', result });
    expect(listed.notice).toEqual(result);
    expect(listed.timers).toEqual([B]);
    expect(listed.busy).toBeNull();
  });

  it('a stale relogin on a reload ends the reload and shows the relogin notice', () => {
    const sent = panelReducer(start, { type: 'sent', timerId: 'a' });
    const answered = panelReducer(sent, { type: 'answered', seq: 1, at: 1, result: { kind: 'not-active' } });
    const rendered = panelReducer(answered, { type: 'rendered', timers: [B], at: 3 });
    const listed = panelReducer(rendered, { type: 'listed', seq: 1, startedAt: 2, cause: 'not-active', result: { kind: 'relogin' } });
    expect(listed.reloading).toBe(false);
    expect(listed.busy).toBeNull();
    expect(listed.notice).toEqual({ kind: 'relogin' });
  });
});
