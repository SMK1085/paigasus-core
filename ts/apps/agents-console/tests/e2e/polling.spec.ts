// SPDX-License-Identifier: Apache-2.0
//
// The progress poller of a replayed event (app/_components/progress-poller.ts) in a real browser. The unit
// test drives its rules with fake timers; this test proves the wiring: the real timers of the page, the
// real Server Action, and the real unmount.
//
// TIME. The first test uses REAL time, because the subject is the 3 seconds. The others use the Playwright
// clock (`page.clock.install()` before the first load): `fastForward(3000)` fires the timer that is due,
// and the answer of the fake host still takes its real time. The host counts every GetInboxEvent with the
// time of its arrival (`ops.log`), so each test counts REQUESTS at the host, not text on the page.
// Reads of the page render come before the replay. `readsAfterReplay` leaves them out.
import type { Page } from '@playwright/test';
import { signIn } from './support/login';
import { expect, test } from './support/harness';
import type { Ops } from './support/ops-world';
import { EVENT_PATH } from './support/ops-page';

/** The GetInboxEvent calls that came after the replay reached the host: the asks of the poller. */
function readsAfterReplay(ops: Ops): number[] {
  const replay = ops.calls('ReplayInboxEvent')[0];
  if (replay === undefined) return [];
  return ops
    .calls('GetInboxEvent')
    .filter((call) => call.at > replay.at)
    .map((call) => call.at);
}

async function replay(page: Page, ops: Ops): Promise<void> {
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  await expect(page.getByTestId('replay-progress')).toBeVisible();
  expect(ops.calls('ReplayInboxEvent')).toHaveLength(1);
}

/** Fires the timer of the poller until the host has `count` asks. Needs the clock. */
async function untilReads(page: Page, ops: Ops, count: number): Promise<void> {
  await expect
    .poll(
      async () => {
        await page.clock.fastForward(3_000);
        return readsAfterReplay(ops).length;
      },
      { timeout: 20_000, intervals: [50] },
    )
    .toBeGreaterThanOrEqual(count);
}

/** The page is hidden or visible, as far as `document.hidden` and the event say. */
async function setVisibility(page: Page, hidden: boolean): Promise<void> {
  await page.evaluate((value) => {
    Object.defineProperty(document, 'hidden', { configurable: true, get: () => value });
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => (value ? 'hidden' : 'visible') });
    document.dispatchEvent(new Event('visibilitychange'));
  }, hidden);
}

test('the first ask comes after about 3 seconds, and the next one 3 seconds after its answer (real time)', async ({ page, harness }) => {
  const ops = harness.useWorld({ ops: { pendingReads: 1_000 } });
  await signIn(page, harness, EVENT_PATH);
  await replay(page, ops);
  const [replayCall] = ops.calls('ReplayInboxEvent');

  await expect.poll(() => readsAfterReplay(ops).length, { timeout: 15_000 }).toBeGreaterThanOrEqual(2);
  const [first, second] = readsAfterReplay(ops);
  expect((first ?? 0) - (replayCall?.at ?? 0)).toBeGreaterThanOrEqual(2_500);
  expect((first ?? 0) - (replayCall?.at ?? 0)).toBeLessThan(10_000);
  expect((second ?? 0) - (first ?? 0)).toBeGreaterThanOrEqual(2_800);
});

// NEXT QUEUES SERVER ACTIONS. A page runs them one after the other, so the HOST never sees two reads at the
// same time, even if the poller asks twice. `ops.maxConcurrentReads` cannot show an overlap. What shows it is
// the NUMBER of asks: the answer of the first ask is held, six more intervals pass, and the answer is released.
// A poller that asks again at each interval has queued six more asks by then, and the host gets them one after
// the other. The poller of the console has one timer, which starts when an answer is in, so the count stays 1.
test('never two asks at a time: a held answer holds the next ask back, and no ask is queued behind it', async ({ page, harness }) => {
  const ops = harness.useWorld({ ops: { pendingReads: 1_000 } });
  await page.clock.install();
  await signIn(page, harness, EVENT_PATH);
  await replay(page, ops);
  const gate = ops.hold('read');

  // The first timer fires, and the host holds the answer. Six more intervals pass at once.
  await page.clock.fastForward(3_000);
  await gate.arrived;
  for (let i = 0; i < 6; i += 1) await page.clock.fastForward(3_000);
  expect(readsAfterReplay(ops)).toHaveLength(1);

  // The answer comes in. The clock still runs in real time, but the wait of 1 second is shorter than the interval of 3 seconds,
  // so no timer is due by itself. A queued ask would not wait for a timer: it would reach the host at once.
  // The signal that the action is over: the answer of the held Server Action reaches the browser.
  const answered = page.waitForResponse((response) => response.request().method() === 'POST' && response.request().headers()['next-action'] !== undefined);
  gate.release();
  await answered;
  // This fixed wait proves that NOTHING happens: no ask follows the answer before the next interval.
  await page.waitForTimeout(1_000);
  expect(readsAfterReplay(ops), 'an ask was queued behind the held one').toHaveLength(1);
  expect(ops.maxConcurrentReads).toBe(1);

  // The next ask follows the answer by one interval, and only one.
  await untilReads(page, ops, 2);
  expect(readsAfterReplay(ops).length).toBeLessThanOrEqual(3);
});

test('the poller stops when the run is done', async ({ page, harness }) => {
  const ops = harness.useWorld({ ops: { pendingReads: 1 } });
  await page.clock.install();
  await signIn(page, harness, EVENT_PATH);
  await replay(page, ops);

  await untilReads(page, ops, 2);
  await expect(page.getByTestId('replay-progress')).toHaveAttribute('data-kind', 'done');
  const count = readsAfterReplay(ops).length;
  expect(count).toBe(2);
  for (let i = 0; i < 5; i += 1) await page.clock.fastForward(30_000);
  // This fixed wait proves that NOTHING happens: a stopped poller sends no ask, so there is no signal to wait for.
  await page.waitForTimeout(500);
  expect(readsAfterReplay(ops)).toHaveLength(count);
});

test('the poller stops when the user leaves the page', async ({ page, harness }) => {
  const ops = harness.useWorld({ ops: { pendingReads: 1_000 } });
  await page.clock.install();
  await signIn(page, harness, EVENT_PATH);
  await replay(page, ops);
  await untilReads(page, ops, 1);

  // A client navigation: the progress component unmounts, and the poller must stop with it.
  await page.getByRole('link', { name: 'Back to the inbox' }).click();
  await expect(page.getByTestId('inbox-page')).toBeVisible();
  // These fixed waits prove that NOTHING happens: an unmounted poller sends no ask, so there is no signal to wait for.
  await page.waitForTimeout(500);
  const count = readsAfterReplay(ops).length;
  for (let i = 0; i < 5; i += 1) await page.clock.fastForward(30_000);
  await page.waitForTimeout(500);
  expect(readsAfterReplay(ops)).toHaveLength(count);
});

test('a hidden tab does not ask, and the poller asks again when the tab is visible', async ({ page, harness }) => {
  const ops = harness.useWorld({ ops: { pendingReads: 1_000 } });
  await page.clock.install();
  await signIn(page, harness, EVENT_PATH);
  await replay(page, ops);

  await setVisibility(page, true);
  for (let i = 0; i < 5; i += 1) await page.clock.fastForward(30_000);
  // This fixed wait proves that NOTHING happens: a hidden tab sends no ask, so there is no signal to wait for.
  await page.waitForTimeout(500);
  expect(readsAfterReplay(ops)).toHaveLength(0);

  await setVisibility(page, false);
  await untilReads(page, ops, 1);
  await untilReads(page, ops, 2);
});

test('after 40 asks the page says that it does not ask any more, and the host gets no 41st ask', async ({ page, harness }) => {
  const ops = harness.useWorld({ ops: { pendingReads: 1_000, readDelayMs: 5 } });
  await page.clock.install();
  await signIn(page, harness, EVENT_PATH);
  await replay(page, ops);

  for (let asks = 1; asks <= 40; asks += 1) await untilReads(page, ops, asks);
  // The short text stays, and a second line says that the page stopped, with the Reload link.
  await expect(page.getByTestId('replay-progress-text')).toHaveText('The event is pending.');
  await expect(page.getByTestId('replay-progress')).toContainText('The page does not ask for the progress any more. Reload to see the state.');
  await expect(page.getByTestId('replay-progress').getByRole('link', { name: 'Reload' })).toBeVisible();
  for (let i = 0; i < 5; i += 1) await page.clock.fastForward(30_000);
  // This fixed wait proves that NOTHING happens: after the limit the poller sends no 41st ask.
  await page.waitForTimeout(500);
  expect(readsAfterReplay(ops)).toHaveLength(40);
});
