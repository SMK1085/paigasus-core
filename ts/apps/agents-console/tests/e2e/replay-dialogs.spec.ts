// SPDX-License-Identifier: Apache-2.0
//
// The two replay dialogs, and the replay after a result that the page cannot see (SMA-799 Task 11). The
// client components have no DOM test (no unit test mounts them), so these tests are the only proof of the
// dialogs. Each test has its own world. The calls of the fake host are the record of what the browser
// sent: `replayFlags()` lists the `confirm_end_approval` value of each ReplayInboxEvent, in order.
import { Code } from '@connectrpc/connect';
import type { Page } from '@playwright/test';
import { agentsError } from '@paigasus/console-core/testing';
import { signIn } from './support/login';
import { expect, test } from './support/harness';
import { EVENT_PATH, EVENTS_TAB_PATH, hostCalls, replayFlags, signInAt } from './support/ops-page';

const SECOND_TEXT = 'This replay ends your open approval request.';
const REFUSAL_TEXT = 'This replay ends an approval request of the owner. Only the owner can confirm it.';

/** True when the focus is inside an open dialog. */
const focusInDialog = (page: Page): Promise<boolean> => page.evaluate(() => document.activeElement?.closest('[role="dialog"]') !== null && document.activeElement !== null);

async function startReplay(page: Page): Promise<void> {
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await expect(page.locator('[role="dialog"][data-state="open"]')).toHaveCount(1);
  await page.getByTestId('replay-confirm').click();
}

test.describe('replay-ends-approval', () => {
  test('the owner gets a second dialog. Cancel and Escape send nothing. Only its button sends true', async ({ page, harness }) => {
    harness.useWorld({ ops: { replayEndsApproval: true, pendingReads: 0 } });
    await signIn(page, harness, EVENT_PATH);
    // A dialog that closed stays in the DOM until its exit animation ends, so "open" is the data-state.
    const dialog = page.locator('[role="dialog"][data-state="open"]');

    // First start: the first dialog sends false. The second dialog opens, and it is the ONLY dialog.
    await startReplay(page);
    await expect(dialog).toHaveCount(1);
    await expect(dialog).toContainText(SECOND_TEXT);
    // The first dialog leaves the DOM, so one dialog is left in all.
    await expect(page.getByRole('dialog')).toHaveCount(1);
    await expect(page.getByTestId('replay-second-confirm')).toBeVisible();
    await expect.poll(() => focusInDialog(page)).toBe(true);
    expect(replayFlags(harness)).toEqual([false]);

    // Cancel: nothing is sent, the dialog closes, and the focus goes back to the trigger.
    await dialog.getByTestId('replay-cancel').click();
    await expect(dialog).toHaveCount(0);
    await expect(page.getByTestId('replay-button')).toBeFocused();
    expect(replayFlags(harness)).toEqual([false]);

    // A new start sends false again. The second dialog opens again. Escape sends nothing.
    await startReplay(page);
    await expect(dialog).toContainText(SECOND_TEXT);
    expect(replayFlags(harness)).toEqual([false, false]);
    await page.keyboard.press('Escape');
    await expect(dialog).toHaveCount(0);
    await expect(page.getByTestId('replay-button')).toBeFocused();
    expect(replayFlags(harness)).toEqual([false, false]);

    // The third start sends false in its first dialog. Only the button of the second dialog sends true.
    await startReplay(page);
    await expect(dialog).toContainText(SECOND_TEXT);
    await page.getByTestId('replay-second-confirm').click();
    await expect(page.getByTestId('replay-progress')).toBeVisible();
    expect(replayFlags(harness)).toEqual([false, false, false, true]);
  });

  test('an administrator gets the refusal text, no second dialog and no request with true', async ({ page, harness }) => {
    harness.useWorld({ ops: { role: 'admin', replayEndsApproval: true } });
    await signIn(page, harness, EVENT_PATH);

    await startReplay(page);
    const failure = page.getByTestId('replay-failure');
    await expect(failure).toHaveText(REFUSAL_TEXT);
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await expect(page.getByTestId('replay-second-confirm')).toHaveCount(0);
    expect(replayFlags(harness)).toEqual([false]);
    // The button is still there: an admin may try again, and it still sends false.
    await startReplay(page);
    await expect.poll(() => replayFlags(harness)).toEqual([false, false]);
    await expect(failure).toHaveText(REFUSAL_TEXT);
    await expect(page.getByRole('dialog')).toHaveCount(0);
  });

  test('the owner who confirms, and the host refuses again, gets the refusal and no loop', async ({ page, harness }) => {
    harness.useWorld({
      ops: { replayEndsApproval: true },
      agents: {
        // The host refuses each submit, also the one with the flag: the owner gets the refusal, and no third dialog.
        replayInboxEvent: () => {
          throw agentsError(Code.FailedPrecondition, 'replay-ends-approval');
        },
      },
    });
    await signIn(page, harness, EVENT_PATH);

    await startReplay(page);
    await expect(page.locator('[role="dialog"][data-state="open"]')).toContainText(SECOND_TEXT);
    await page.getByTestId('replay-second-confirm').click();
    await expect(page.getByTestId('replay-failure')).toHaveText(REFUSAL_TEXT);
    await expect(page.getByRole('dialog')).toHaveCount(0);
    expect(replayFlags(harness)).toEqual([false, true]);
  });
});

test('a screened event says that the screen checks it again and that a tool call can run again', async ({ page, harness }) => {
  harness.useWorld({ ops: { screened: true } });
  await signIn(page, harness, EVENT_PATH);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await expect(page.getByTestId('replay-confirm-text')).toHaveText('The screen checks the event again. A tool call that already ran can run again.');
});

test('the replay dialog names the type and the time of its event, and the button has its description', async ({ page, harness }) => {
  await signIn(page, harness, EVENT_PATH);
  const button = page.getByTestId('replay-button');
  await expect(button).toBeEnabled();
  await expect(button).toHaveAccessibleName('Replay');
  await expect(button).toHaveAccessibleDescription(/ticket\.created/);
  await button.click();
  const target = page.getByTestId('replay-target');
  await expect(target).toContainText('ticket.created');
  await expect(target).toContainText(/received \d{1,2} [A-Z][a-z]{2} \d{4}, \d{2}:\d{2} UTC/);
});

test('an event that is not screened says only that a tool call can run again', async ({ page, harness }) => {
  await signIn(page, harness, EVENT_PATH);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await expect(page.getByTestId('replay-confirm-text')).toHaveText('A tool call that already ran can run again.');
});

for (const [name, path] of [
  ['the event page', EVENT_PATH],
  ['the Events tab', EVENTS_TAB_PATH],
] as const) {
  test(`after a replay, an event that dies again shows Reload on ${name}, and the Replay button works again`, async ({ page, harness }) => {
    harness.useWorld({ ops: { secondDeath: true, pendingReads: 1 } });
    await signInAt(page, harness, path);
    await page.evaluate(() => {
      document.documentElement.dataset['e2eMark'] = 'kept';
    });

    await startReplay(page);
    const progress = page.getByTestId('replay-progress');
    await expect(progress).toHaveAttribute('data-kind', 'dead', { timeout: 30_000 });
    await expect(page.getByTestId('replay-progress-text')).toHaveText('The event is dead again. Reload to see the reason.');
    expect(replayFlags(harness)).toEqual([false]);

    // Reload is a plain anchor: a real document load. The mark is gone, and the Replay button is back.
    await progress.getByRole('link', { name: 'Reload' }).click();
    await expect(page.getByTestId('replay-button')).toBeEnabled();
    await expect(page.locator('html')).not.toHaveAttribute('data-e2e-mark', 'kept');
    await expect(page.getByTestId('replay-progress')).toHaveCount(0);

    // The button of the new page works: a second replay, a second flag, a second progress.
    await startReplay(page);
    await expect(page.getByTestId('replay-progress')).toHaveAttribute('data-kind', 'dead', { timeout: 30_000 });
    expect(replayFlags(harness)).toEqual([false, false]);
  });
}

// The key of the Replay button must make a new button inside the data table (SMA-1136). The test stays on one
// filter: a change of the filter removes the row, and then the test passes with no key.
test('a second death gives a new Replay button on the Events tab after a client navigation to the same filter', async ({ page, harness }) => {
  harness.useWorld({ ops: { secondDeath: true, pendingReads: 1 } });
  await signInAt(page, harness, EVENTS_TAB_PATH);
  await page.evaluate(() => {
    document.documentElement.dataset['e2eMark'] = 'kept';
  });
  await startReplay(page);
  await expect(page.getByTestId('replay-progress')).toHaveAttribute('data-kind', 'dead', { timeout: 30_000 });

  const reads = hostCalls(harness, 'ListInboxEvents').length;
  await page.getByTestId('status-dead').click();
  await expect.poll(() => hostCalls(harness, 'ListInboxEvents').length).toBeGreaterThan(reads);
  await expect(page.getByTestId('replay-progress')).toHaveCount(0);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await expect(page.locator('html')).toHaveAttribute('data-e2e-mark', 'kept');
});

for (const [name, path, link] of [
  ['the event page', EVENT_PATH, 'Reload'],
  ['the Events tab', EVENTS_TAB_PATH, 'Open the event'],
] as const) {
  test(`an event that another tab replayed gives "not dead any more" with a link on ${name}`, async ({ page, harness, context }) => {
    harness.useWorld({ ops: { pendingReads: 0 } });
    await signInAt(page, harness, path);
    await expect(page.getByTestId('replay-button')).toBeEnabled();

    // The second tab replays the event, and the run ends: the event is done.
    const other = await context.newPage();
    await other.goto(harness.url(path));
    await expect(other.getByTestId('replay-button')).toBeEnabled();
    await other.getByTestId('replay-button').click();
    await other.getByTestId('replay-confirm').click();
    await expect(other.getByTestId('replay-progress')).toHaveAttribute('data-kind', 'done', { timeout: 30_000 });
    await other.close();

    // The first tab still shows the button. Its replay gets `event-not-dead`.
    await startReplay(page);
    const text = page.getByTestId('replay-not-dead');
    await expect(text).toBeVisible();
    await expect(text).toContainText('The event is not dead any more.');
    await expect(text.getByRole('link', { name: link })).toBeVisible();
    // The link leads to a page that shows the true state.
    await text.getByRole('link', { name: link }).click();
    await expect(page.getByTestId('event-status')).toHaveText('Done');
  });
}
