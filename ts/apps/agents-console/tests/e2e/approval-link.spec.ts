// SPDX-License-Identifier: Apache-2.0
//
// The link to the approvals of an inbox, in a real browser. Only the host knows if the token of the
// owner comes from an approver client. GetOperatedInbox says it in `callerCanApprove`. The console shows
// the link only when the caller can approve. A direct visit to the approvals tab still works, and it
// explains why the owner cannot decide. An older host that does not set the field keeps the link: the
// spec replay-approve.spec.ts covers that case, as its world does not set `approverClient`.
import type { Page } from '@playwright/test';
import { signIn } from './support/login';
import { expect, test } from './support/harness';
import { APPROVALS_TAB_PATH, EVENT_PATH, open } from './support/ops-page';

/** The text of APPROVER_CLIENT_TEXT in app/_components/pending-approvals.tsx. A test may not import app code. */
const APPROVER_CLIENT_TEXT = 'This console is not an approver client of the agent host. Ask your administrator.';

async function replayToDone(page: Page): Promise<void> {
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  await expect(page.getByTestId('replay-progress')).toHaveAttribute('data-kind', 'done', { timeout: 30_000 });
  // The count shows in the same render as the link, so a missing link after it is a real absence.
  await expect(page.getByTestId('replay-approvals')).toHaveText('1 call waits for your approval');
}

test('an owner whose token does not come from an approver client sees no link to the approvals', async ({ page, harness }) => {
  harness.useWorld({ ops: { approverClient: false, runStatus: 'deferred', pendingReads: 0 } });
  await signIn(page, harness, EVENT_PATH);
  await replayToDone(page);
  await expect(page.getByTestId('replay-approvals-link')).toHaveCount(0);

  // The event page after the run: the newest run is deferred, and the page has no link.
  await open(page, harness, EVENT_PATH);
  await expect(page.getByTestId('event-runs')).toContainText('deferred');
  await expect(page.getByTestId('event-approvals-link')).toHaveCount(0);

  // A direct visit to the approvals tab explains why the owner cannot decide, and offers no button.
  await open(page, harness, APPROVALS_TAB_PATH);
  await expect(page.getByText(APPROVER_CLIENT_TEXT)).toBeVisible();
  await expect(page.getByRole('button', { name: 'Approve' })).toHaveCount(0);
});

test('an owner whose token comes from an approver client sees the link to the approvals', async ({ page, harness }) => {
  harness.useWorld({ ops: { approverClient: true, runStatus: 'deferred', pendingReads: 0 } });
  await signIn(page, harness, EVENT_PATH);
  await replayToDone(page);
  await expect(page.getByTestId('replay-approvals-link')).toHaveCount(1);

  await open(page, harness, EVENT_PATH);
  await expect(page.getByTestId('event-runs')).toContainText('deferred');
  await expect(page.getByTestId('event-approvals-link')).toHaveCount(1);
  await page.getByTestId('event-approvals-link').getByRole('link').click();
  await expect(page.getByTestId('inbox-tab-content')).toHaveAttribute('data-tab', 'approvals');
  await expect(page.getByRole('button', { name: 'Approve' })).toBeEnabled();
});
