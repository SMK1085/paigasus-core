// SPDX-License-Identifier: Apache-2.0
//
// The Timers tab of an inbox in a real browser (SMA-963 PR 2, Task 6). The Node tests prove the decisions of
// the reducer and the views (tests/unit/timer-model.test.ts, timer-panel.test.tsx). This file proves what only
// a browser shows: a click, the focus after a dialog, the timer of 20 seconds, and what the host got.
//
// The fake host keeps the timers with the rules of the real host (fake-timers.ts). `ops.timers` moves its clock
// and fires a timer. `timerChanges` is what the host GOT, with the bearer of the session.
//
// TIME. The console decides "past" with the real clock, so a test that needs a past due time seeds the year 2020,
// and a test that needs a future due time seeds the year 2099. The clock of the fake host is a separate value.
//
// Texts of the page are written out here and not imported from the app. A change of a text then fails a test on purpose.
import type { Locator, Page } from '@playwright/test';
import { expect, test } from './support/harness';
import { AGENTS_DESCRIPTOR } from './support/world';
import { FAILED_TIMERS_PATH, hostCalls, INBOX_A_PATH, signInAt, TIMERS_TAB_PATH, timerChanges } from './support/ops-page';
import { SECRETS, TIMER_FAILED_ID, TIMER_FOLLOW_UP_ID, TIMER_SCHEDULE_ID } from './support/ops-world';

const OWNER_ONLY = 'Only the owner can see this';
/** 2020-01-01T00:00Z and 2099-01-01T00:00Z. */
const LONG_PAST = 1577836800n;
const FAR_FUTURE = 4070908800n;

const rowOf = (page: Page, timerId: string): Locator => page.locator(`[data-testid="timer-row"][data-timer-id="${timerId}"]`);
const notice = (page: Page): Locator => page.getByTestId('timer-notice');

test('the owner pauses a schedule, sees it paused, resumes it, and sees the next slot', async ({ page, harness }) => {
  const ops = harness.useWorld();
  const { accessToken } = await signInAt(page, harness, TIMERS_TAB_PATH);
  const row = rowOf(page, TIMER_SCHEDULE_ID);
  await expect(row.getByTestId('timer-status')).toHaveText('Active');
  await expect(row.getByTestId('timer-times')).toContainText('Next 22 Dec 2026, 08:00 UTC (22 Dec 2026, 09:00 Europe/Berlin)');
  await expect(row.getByTestId('timer-cron')).toHaveText('Cron: 0 9 * * 1-5');

  await row.getByTestId('timer-pause').click();
  await expect(row.getByTestId('timer-status')).toHaveText('Paused');
  await expect(row.getByTestId('timer-times')).toContainText('Paused. It fires at the first slot after a resume.');
  await expect(notice(page)).toContainText('The timer is paused.');

  // The slot of 2026-12-22 09:00 passes while the timer is paused.
  ops.timers.setNow(1797940800n);
  await row.getByTestId('timer-resume').click();
  await expect(row.getByTestId('timer-status')).toHaveText('Active');
  await expect(row.getByTestId('timer-times')).toContainText('Next 23 Dec 2026, 08:00 UTC (23 Dec 2026, 09:00 Europe/Berlin)');
  await expect(notice(page)).toContainText('The timer is active again.');

  const bearer = `Bearer ${accessToken}`;
  expect(timerChanges(harness)).toEqual([
    { method: 'PauseTimer', timerId: TIMER_SCHEDULE_ID, authorization: bearer },
    { method: 'ResumeTimer', timerId: TIMER_SCHEDULE_ID, authorization: bearer },
  ]);
});

test('a filter change resets the panel: the old notice goes and the failed rows show', async ({ page, harness }) => {
  harness.useWorld();
  await signInAt(page, harness, TIMERS_TAB_PATH);
  await rowOf(page, TIMER_SCHEDULE_ID).getByTestId('timer-pause').click();
  await expect(notice(page)).toContainText('The timer is paused.');

  await page.getByTestId('timers-failed').click();
  await expect(rowOf(page, TIMER_FAILED_ID)).toBeVisible();
  await expect(rowOf(page, TIMER_SCHEDULE_ID)).toHaveCount(0);
  await expect(notice(page)).toHaveText('');
});

test('a paused follow-up in the past says that it fires at once when resumed', async ({ page, harness }) => {
  harness.useWorld({ ops: { timers: [{ timerId: TIMER_FOLLOW_UP_ID, kind: 'follow-up', status: 'paused', createdAt: 1797810000n, scheduledAt: LONG_PAST }] } });
  await signInAt(page, harness, TIMERS_TAB_PATH);
  const row = rowOf(page, TIMER_FOLLOW_UP_ID);
  await expect(row.getByTestId('timer-times')).toContainText('Due 1 Jan 2020, 00:00 UTC');
  await expect(row.getByTestId('timer-times')).toContainText('It fires at once when you resume it.');
});

test('a paused follow-up in the future has no "fires at once" line', async ({ page, harness }) => {
  harness.useWorld();
  await signInAt(page, harness, TIMERS_TAB_PATH);
  const row = rowOf(page, TIMER_FOLLOW_UP_ID);
  await expect(row.getByTestId('timer-times')).toContainText('Due 1 Jan 2099, 00:00 UTC');
  await expect(row.getByTestId('timer-times')).not.toContainText('fires at once');
});

test('cancel asks first: Keep the timer sends nothing, Cancel the timer sends one CancelTimer', async ({ page, harness }) => {
  harness.useWorld();
  const { accessToken } = await signInAt(page, harness, TIMERS_TAB_PATH);
  const row = rowOf(page, TIMER_SCHEDULE_ID);

  await row.getByTestId('timer-cancel').click();
  await expect(page.getByRole('alertdialog')).toContainText('Cancel this timer?');
  await page.getByRole('alertdialog').getByRole('button', { name: 'Keep the timer' }).click();
  await expect(page.getByRole('alertdialog')).toHaveCount(0);
  // The focus goes back to the Cancel button of the row.
  await expect(row.getByTestId('timer-cancel')).toBeFocused();
  expect(timerChanges(harness)).toEqual([]);
  await expect(row.getByTestId('timer-status')).toHaveText('Active');

  await row.getByTestId('timer-cancel').click();
  // The visible paragraph is the description of the dialog: the text is in the page once.
  await expect(page.getByRole('alertdialog')).toHaveAccessibleDescription('A cancel is final. The timer does not fire again. You cannot undo it.');
  await expect(page.getByText('A cancel is final.')).toHaveCount(1);
  await page.getByRole('alertdialog').getByRole('button', { name: 'Cancel the timer' }).click();
  await expect(row.getByTestId('timer-status')).toHaveText('Cancelled');
  await expect(page.getByRole('alertdialog')).toHaveCount(0);
  // The row button is gone, so the focus goes to the row and not to the page body.
  await expect(row).toBeFocused();
  await expect(row.getByTestId('timer-actions')).toHaveCount(0);
  // The message is a toast. The notice of the panel does not say it a second time.
  await expect(page.getByTestId('toast-region')).toContainText('The timer is cancelled.');
  await expect(notice(page)).toHaveText('');
  expect(timerChanges(harness)).toEqual([{ method: 'CancelTimer', timerId: TIMER_SCHEDULE_ID, authorization: `Bearer ${accessToken}` }]);
});

test('a timer that fired after the render: the pause answers timer-not-active, the list reloads and says so', async ({ page, harness }) => {
  const ops = harness.useWorld({ ops: { timers: [{ timerId: TIMER_FOLLOW_UP_ID, kind: 'follow-up', createdAt: 1797810000n, scheduledAt: FAR_FUTURE }] } });
  await signInAt(page, harness, TIMERS_TAB_PATH);
  const row = rowOf(page, TIMER_FOLLOW_UP_ID);
  await expect(row.getByTestId('timer-status')).toHaveText('Active');
  expect(hostCalls(harness, 'ListTimers')).toHaveLength(1);

  // The scheduler fires the follow-up after the page rendered.
  ops.timers.fire(TIMER_FOLLOW_UP_ID);
  await row.getByTestId('timer-pause').click();
  await expect(notice(page)).toContainText('The timer could not change. The list shows its current state.');
  await expect(row).toHaveCount(0);
  await expect(page.getByText('This inbox has no live timers.')).toBeVisible();

  const methods = harness.agents.operatorCalls.map((call) => call.method).filter((method) => method === 'ListTimers' || method === 'PauseTimer');
  expect(methods).toEqual(['ListTimers', 'PauseTimer', 'ListTimers']);
});

test('the failed filter shows the failed timer with its tries and no button', async ({ page, harness }) => {
  harness.useWorld();
  await signInAt(page, harness, TIMERS_TAB_PATH);
  await expect(page.getByTestId('timer-row')).toHaveCount(2);
  await page.getByTestId('timers-failed').click();
  await expect(page.getByTestId('timer-row')).toHaveCount(1);
  const row = rowOf(page, TIMER_FAILED_ID);
  await expect(row.getByTestId('timer-status')).toHaveText('Failed');
  await expect(row.getByTestId('timer-times')).toContainText('Tried 10 times');
  await expect(row.getByTestId('timer-failure')).toContainText(SECRETS.timerFailure);
  await expect(row.getByTestId('timer-actions')).toHaveCount(0);
  await expect(page.getByTestId('timer-pause')).toHaveCount(0);
  await expect(page.getByTestId('timer-resume')).toHaveCount(0);
  await expect(page.getByTestId('timer-cancel')).toHaveCount(0);
});

test('an archived agent shows no button', async ({ page, harness }) => {
  harness.useWorld({ ops: { archived: true } });
  await signInAt(page, harness, TIMERS_TAB_PATH);
  await expect(page.getByTestId('timer-row')).toHaveCount(2);
  await expect(page.getByTestId('timers-archived')).toHaveText('This agent is archived. Its timers cannot change.');
  await expect(page.getByTestId('timer-actions')).toHaveCount(0);
  await expect(page.getByTestId('timer-pause')).toHaveCount(0);
  await expect(page.getByTestId('timer-resume')).toHaveCount(0);
  await expect(page.getByTestId('timer-cancel')).toHaveCount(0);
});

test('an admin sees the timers with buttons, and "Only the owner can see this" for the note and the failure', async ({ page, harness }) => {
  harness.useWorld({ ops: { role: 'admin' } });
  const { accessToken } = await signInAt(page, harness, TIMERS_TAB_PATH);
  const row = rowOf(page, TIMER_SCHEDULE_ID);
  await expect(row.getByTestId('timer-note')).toContainText(OWNER_ONLY);
  await expect(row.getByTestId('timer-note')).not.toContainText(SECRETS.timerNote);
  await expect(row.getByTestId('timer-pause')).toBeEnabled();
  await expect(row.getByTestId('timer-cancel')).toBeEnabled();

  // An admin may pause. The answer holds no note either.
  await row.getByTestId('timer-pause').click();
  await expect(row.getByTestId('timer-status')).toHaveText('Paused');
  await expect(row.getByTestId('timer-note')).toContainText(OWNER_ONLY);
  expect(timerChanges(harness)).toEqual([{ method: 'PauseTimer', timerId: TIMER_SCHEDULE_ID, authorization: `Bearer ${accessToken}` }]);

  await page.getByTestId('timers-failed').click();
  await expect(page.getByTestId('timer-row')).toHaveCount(1);
  await expect(rowOf(page, TIMER_FAILED_ID).getByTestId('timer-failure')).toContainText(OWNER_ONLY);
  await expect(page.locator('body')).not.toContainText(SECRETS.timerFailure);
});

test('a pause with no answer after 20 seconds says that the result is not known, and Load the list reads it', async ({ page, harness }) => {
  const ops = harness.useWorld();
  await page.clock.install();
  await signInAt(page, harness, TIMERS_TAB_PATH);
  const row = rowOf(page, TIMER_SCHEDULE_ID);

  const gate = ops.hold('timer');
  await row.getByTestId('timer-pause').click();
  await gate.arrived;
  // The panel is busy: the guard of 20 seconds runs.
  await expect(row.getByTestId('timer-pause')).toBeDisabled();
  await expect(notice(page)).not.toContainText('The result is not known');
  await page.clock.fastForward(20_000 + 1_000);
  await expect(notice(page)).toContainText('The result is not known. Load the list to see the state of the timer.');

  // Load the list. The first write has no answer yet, and the console sends no second write.
  await page.getByTestId('timer-reload').click();
  gate.release();
  await expect(row.getByTestId('timer-status')).toHaveText('Paused');
  await expect(notice(page)).not.toContainText('The result is not known');
  await expect.poll(() => hostCalls(harness, 'ListTimers').length).toBe(2);
  expect(timerChanges(harness)).toHaveLength(1);
});

test('a late cancel answer of timer A does not close the dialog of timer B, and the toast names timer A', async ({ page, harness }) => {
  const ops = harness.useWorld();
  await page.clock.install();
  await signInAt(page, harness, TIMERS_TAB_PATH);
  const first = rowOf(page, TIMER_SCHEDULE_ID);
  const second = rowOf(page, TIMER_FOLLOW_UP_ID);
  const dialog = page.getByRole('alertdialog');

  const gate = ops.hold('timer');
  await first.getByTestId('timer-cancel').click();
  await dialog.getByRole('button', { name: 'Cancel the timer' }).click();
  await gate.arrived;
  await page.clock.fastForward(21_000);
  await expect(dialog).toContainText('The result is not known.');
  await dialog.getByRole('button', { name: 'Keep the timer' }).click();
  await expect(dialog).toHaveCount(0);
  await second.getByTestId('timer-cancel').click();
  await expect(dialog).toContainText('Follow-up. Due 1 Jan 2099, 00:00 UTC');
  gate.release();

  // U+2068 and U+2069 isolate the cron text.
  await expect(page.getByTestId('toast-region')).toContainText('The timer is cancelled: Schedule, cron \u20680 9 * * 1-5\u2069. Next 22 Dec 2026, 08:00 UTC');
  await expect(first.getByTestId('timer-status')).toHaveText('Cancelled');
  await expect(dialog).toContainText('Follow-up. Due 1 Jan 2099, 00:00 UTC');
  await expect(dialog.getByRole('button', { name: 'Keep the timer' })).toBeFocused();
  await expect(second.getByTestId('timer-status')).toHaveText('Paused');
  expect(timerChanges(harness)).toHaveLength(1);
});

test('after a reload the Next link uses the token of that list read', async ({ page, harness }) => {
  const ops = harness.useWorld({ ops: { timers: [{ timerId: TIMER_FOLLOW_UP_ID, kind: 'follow-up', createdAt: 1797810000n, scheduledAt: FAR_FUTURE }] } });
  ops.timerPageTokens.push('tok-first', 'tok-second');
  await signInAt(page, harness, TIMERS_TAB_PATH);
  const pager = page.getByRole('navigation', { name: 'Timers pages' });
  await expect(pager.getByRole('link', { name: /next/i })).toHaveAttribute('href', /pageToken=tok-first/);

  ops.timers.fire(TIMER_FOLLOW_UP_ID);
  await rowOf(page, TIMER_FOLLOW_UP_ID).getByTestId('timer-pause').click();
  await expect(notice(page)).toContainText('The timer could not change. The list shows its current state.');
  await expect(pager.getByRole('link', { name: /next/i })).toHaveAttribute('href', /pageToken=tok-second/);
});

test('a Load the list read with no answer after 20 seconds shows a failure and gives the controls back', async ({ page, harness }) => {
  const ops = harness.useWorld();
  await page.clock.install();
  await signInAt(page, harness, TIMERS_TAB_PATH);
  const row = rowOf(page, TIMER_SCHEDULE_ID);

  const write = ops.hold('timer');
  await row.getByTestId('timer-pause').click();
  await write.arrived;
  await page.clock.fastForward(21_000);
  await expect(notice(page)).toContainText('The result is not known.');

  const read = ops.hold('timer-list');
  await page.getByTestId('timer-reload').click();
  await read.arrived;
  await expect(page.getByTestId('timer-reload')).toBeDisabled();
  await page.clock.fastForward(21_000);
  await expect(notice(page)).toContainText('The list could not be read again.');
  // The failed notice offers the same action as the unknown-result notice.
  await expect(page.getByTestId('timer-reload')).toBeEnabled();
  write.release();
  read.release();
});

test('the Timers tab is absent for a host without agents.timers, and ?tab=timers shows Events', async ({ page, harness }) => {
  harness.useWorld();
  await signInAt(page, harness, INBOX_A_PATH);
  await expect(page.getByTestId('tab-timers')).toBeVisible();
  harness.agentsHttp.setServiceInfo({ ...AGENTS_DESCRIPTOR, capabilities: AGENTS_DESCRIPTOR.capabilities.filter((capability) => capability !== 'agents.timers') });
  harness.agents.operatorCalls.length = 0;
  await page.goto(harness.url(TIMERS_TAB_PATH));
  await expect(page.getByTestId('tab-events')).toBeVisible();
  await expect(page.getByTestId('tab-timers')).toHaveCount(0);
  await expect(page.getByTestId('inbox-tab-content')).toHaveAttribute('data-tab', 'events');
  expect(hostCalls(harness, 'ListTimers')).toHaveLength(0);
});

test('the failed filter path loads as a document', async ({ page, harness }) => {
  harness.useWorld();
  await signInAt(page, harness, FAILED_TIMERS_PATH);
  await expect(page.getByTestId('timer-row')).toHaveCount(1);
  await expect(rowOf(page, TIMER_FAILED_ID)).toBeVisible();
});
