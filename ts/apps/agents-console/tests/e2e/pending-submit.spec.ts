// SPDX-License-Identifier: Apache-2.0
//
// A submit that has no answer yet (SMA-799 Task 11). While the host holds its answer:
//   - Cancel, the close button, Escape and a click outside the dialog do nothing, so a dialog cannot be left
//     half way when the answer may still say that the replay happened;
//   - after 20 seconds the dialog shows the late-answer notice, and its Reload link WORKS. A visibility check
//     is not enough: an element behind the overlay is visible too, so the test CLICKS the link, and Playwright
//     checks that the click reaches the link and not the overlay.
//
// TIME. The 20 seconds are the client timer of the page (pending-guard.ts), so the test uses the Playwright
// clock (`page.clock.install()` before the first load, `fastForward` after). The clock works with this
// app: the page still hydrates and the fetch of the action still ends in real time. The hold itself is
// real: `ops.hold('replay')` keeps the answer of the fake host until the test lets it go.
import type { Page } from '@playwright/test';
import { signIn } from './support/login';
import { expect, test } from './support/harness';
import { EVENT_PATH, replayFlags } from './support/ops-page';

const SLOW_MS = 20_000;

async function expectHeldDialog(page: Page, dialog: ReturnType<Page['locator']>, submitTestId: string): Promise<void> {
  // The buttons cannot be used while the submit runs.
  await expect(dialog.getByTestId('replay-cancel')).toBeDisabled();
  await expect(dialog.getByTestId(submitTestId)).toBeDisabled();
  await expect(dialog.getByRole('button', { name: 'Close' })).toBeDisabled();
  // Escape does nothing.
  await page.keyboard.press('Escape');
  await expect(dialog).toBeVisible();
  // A click outside the dialog does nothing: the top left corner is on the overlay.
  await page.mouse.click(4, 4);
  await expect(dialog).toBeVisible();
  // The dialog is the only one, and it is still open.
  await expect(page.locator('[role="dialog"][data-state="open"]')).toHaveCount(1);
}

async function expectLateNotice(page: Page, dialog: ReturnType<Page['locator']>): Promise<void> {
  await expect(dialog.getByTestId('replay-slow')).toHaveCount(0);
  await page.clock.fastForward(SLOW_MS + 1_000);
  const notice = dialog.getByTestId('replay-slow');
  await expect(notice).toContainText('The result is not known. Reload to see the state.');
  // The click goes through the overlay to the link: a plain anchor, so it is a document load of the page.
  await page.evaluate(() => {
    document.documentElement.dataset['e2eMark'] = 'kept';
  });
  const navigation = page.waitForURL((url) => url.pathname === EVENT_PATH, { waitUntil: 'load' });
  await notice.getByRole('link', { name: 'Reload' }).click();
  await navigation;
  await expect(page.locator('html')).not.toHaveAttribute('data-e2e-mark', 'kept');
}

test('the first dialog ignores Cancel, close, Escape and a click outside while the answer is held, and its Reload link works after 20 seconds', async ({ page, harness }) => {
  const ops = harness.useWorld();
  await page.clock.install();
  await signIn(page, harness, EVENT_PATH);
  const gate = ops.hold('replay');
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  const dialog = page.locator('[role="dialog"][data-state="open"]');
  await page.getByTestId('replay-confirm').click();
  await gate.arrived;

  await expectHeldDialog(page, dialog, 'replay-confirm');
  await expectLateNotice(page, dialog);
  gate.release();
  // The held replay is in the host: one call, with the flag false. The page that the link loaded is a new page.
  expect(replayFlags(harness)).toEqual([false]);
});

test('the second dialog ignores Cancel, close, Escape and a click outside while the answer is held, and its Reload link works after 20 seconds', async ({ page, harness }) => {
  const ops = harness.useWorld({ ops: { replayEndsApproval: true } });
  await page.clock.install();
  await signIn(page, harness, EVENT_PATH);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  const dialog = page.locator('[role="dialog"][data-state="open"]');
  await expect(dialog).toContainText('This replay ends your open approval request.');
  await expect(page.getByRole('dialog')).toHaveCount(1);

  // Only the second submit is held.
  const gate = ops.hold('replay');
  await page.getByTestId('replay-second-confirm').click();
  await gate.arrived;

  await expectHeldDialog(page, dialog, 'replay-second-confirm');
  await expectLateNotice(page, dialog);
  gate.release();
  expect(replayFlags(harness)).toEqual([false, true]);
});
