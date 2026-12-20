// SPDX-License-Identifier: Apache-2.0
//
// Focus and announcement of the replay (SMA-799 Task 11), with a keyboard user in mind. The focus goes into
// a dialog when it opens, back to the trigger when a dialog is cancelled, and to the progress region when a
// replay succeeds, through the first dialog and through the second. A failure text must not stay under
// `aria-hidden` once the dialog has closed: a dialog hides the page behind it from a screen reader, and the
// attribute must go with the dialog, or the text that arrived while it was open stays unannounced.
import { Code } from '@connectrpc/connect';
import type { Page } from '@playwright/test';
import { agentsError } from '@paigasus/console-core/testing';
import { signIn } from './support/login';
import { expect, test } from './support/harness';
import { EVENT_PATH } from './support/ops-page';

const insideDialog = (page: Page): Promise<boolean> => page.evaluate(() => document.activeElement !== null && document.activeElement.closest('[role="dialog"]') !== null);

/** True when no ancestor of the element is hidden from assistive technology. */
async function exposed(page: Page, testId: string): Promise<boolean> {
  return await page.getByTestId(testId).evaluate((element) => element.closest('[aria-hidden="true"], [inert]') === null);
}

test('the focus goes into the first dialog, and back to the trigger after Cancel', async ({ page, harness }) => {
  harness.useWorld();
  await signIn(page, harness, EVENT_PATH);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await expect(page.locator('[role="dialog"][data-state="open"]')).toHaveCount(1);
  await expect.poll(() => insideDialog(page)).toBe(true);

  await page.getByTestId('replay-cancel').click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(page.getByTestId('replay-button')).toBeFocused();
});

test('the focus goes into the second dialog, and back to the trigger after Cancel', async ({ page, harness }) => {
  harness.useWorld({ ops: { replayEndsApproval: true } });
  await signIn(page, harness, EVENT_PATH);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  await expect(page.getByTestId('replay-second-confirm')).toBeVisible();
  await expect.poll(() => insideDialog(page)).toBe(true);

  await page.locator('[role="dialog"][data-state="open"]').getByTestId('replay-cancel').click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(page.getByTestId('replay-button')).toBeFocused();
});

test('after a replay through the first dialog the focus is on the progress region', async ({ page, harness }) => {
  harness.useWorld({ ops: { pendingReads: 1_000 } });
  await signIn(page, harness, EVENT_PATH);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();

  await expect(page.getByTestId('replay-progress')).toBeFocused();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  // The live region was mounted before the text came into it, and it is not hidden.
  await expect(page.getByTestId('replay-status')).toHaveAttribute('aria-live', 'polite');
  await expect.poll(() => exposed(page, 'replay-progress')).toBe(true);
});

test('after a replay through the second dialog the focus is on the progress region', async ({ page, harness }) => {
  harness.useWorld({ ops: { replayEndsApproval: true, pendingReads: 1_000 } });
  await signIn(page, harness, EVENT_PATH);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  await page.getByTestId('replay-second-confirm').click();

  await expect(page.getByTestId('replay-progress')).toBeFocused();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect.poll(() => exposed(page, 'replay-progress')).toBe(true);
});

test('a failure after the first dialog is not under aria-hidden when the dialog has closed', async ({ page, harness }) => {
  harness.useWorld({
    agents: {
      replayInboxEvent: () => {
        throw agentsError(Code.PermissionDenied, 'forbidden');
      },
    },
  });
  await signIn(page, harness, EVENT_PATH);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();

  await expect(page.getByTestId('replay-failure')).toHaveText('You cannot replay this event.');
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect.poll(() => exposed(page, 'replay-failure')).toBe(true);
  await expect(page.getByTestId('replay-failure-region')).toHaveAttribute('aria-live', 'assertive');
});

test('a refusal after the second dialog is not under aria-hidden when the dialog has closed', async ({ page, harness }) => {
  harness.useWorld({
    agents: {
      replayInboxEvent: () => {
        throw agentsError(Code.FailedPrecondition, 'replay-ends-approval');
      },
    },
  });
  await signIn(page, harness, EVENT_PATH);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  await page.getByTestId('replay-second-confirm').click();

  await expect(page.getByTestId('replay-failure')).toContainText('Only the owner can confirm it.');
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect.poll(() => exposed(page, 'replay-failure')).toBe(true);
});
