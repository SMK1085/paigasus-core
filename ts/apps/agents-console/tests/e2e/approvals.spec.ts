// SPDX-License-Identifier: Apache-2.0
//
// The decision forms of the approvals (SMA-799 Task 11), in a real browser: the right approval goes to the
// host with the right inbox and the bearer of the session, a neighbour keeps its buttons, and two tabs that
// decide in opposite ways never both read "You approved" or "You denied".
import { signIn } from './support/login';
import { expect, test } from './support/harness';
import { APPROVALS_TAB_PATH, decisions, ORG_APPROVALS_PATH, open } from './support/ops-page';
import { B_APPROVAL_ID, EXISTING_APPROVAL_ID, INBOX_A_PRN, INBOX_B_PRN } from './support/ops-world';

test('two approvals on one page: approving the second sends only its id, and the first keeps its buttons', async ({ page, harness }) => {
  harness.useWorld({ ops: { existingApproval: true, inboxBApproval: true } });
  const { accessToken } = await signIn(page, harness, '/agents/overview');
  await open(page, harness, ORG_APPROVALS_PATH);
  const items = page.getByTestId('pending-approval');
  await expect(items).toHaveCount(2);
  const [first, second] = [items.nth(0), items.nth(1)];
  await expect(first.getByRole('button', { name: 'Approve' })).toBeEnabled();
  await expect(second.getByRole('button', { name: 'Approve' })).toBeEnabled();

  await second.getByRole('button', { name: 'Approve' }).click();
  await expect(second.getByTestId('approval-outcome')).toHaveText('You approved this request. The agent continues the run.');

  // The first approval keeps both buttons, and no text of an outcome.
  await expect(first.getByRole('button', { name: 'Approve' })).toBeEnabled();
  await expect(first.getByRole('button', { name: 'Deny' })).toBeEnabled();
  await expect(first.getByTestId('approval-outcome')).toHaveCount(0);
  // The host got one decision: the id of the second approval, its own inbox, the bearer of this session.
  const sent = decisions(harness);
  expect(sent).toHaveLength(1);
  expect(sent[0]).toMatchObject({ approvalId: B_APPROVAL_ID, inboxPrn: INBOX_B_PRN, authorization: `Bearer ${accessToken}` });
  expect(sent[0]?.inboxPrn).not.toBe(INBOX_A_PRN);
  expect(sent[0]?.approvalId).not.toBe(EXISTING_APPROVAL_ID);
});

test('two tabs with opposite decisions: the second tab shows the closed text, never a decision that it did not record', async ({ page, harness, context }) => {
  const ops = harness.useWorld({ ops: { existingApproval: true } });
  await signIn(page, harness, '/agents/overview');
  await open(page, harness, APPROVALS_TAB_PATH);
  const other = await context.newPage();
  await open(other, harness, APPROVALS_TAB_PATH);
  await expect(page.getByRole('button', { name: 'Approve' })).toBeEnabled();
  await expect(other.getByRole('button', { name: 'Deny' })).toBeEnabled();

  await page.getByRole('button', { name: 'Approve' }).click();
  await expect(page.getByTestId('approval-outcome')).toHaveText('You approved this request. The agent continues the run.');

  // The second tab still has its buttons. Its Deny reaches the host, and the host says that the request is closed.
  await other.getByRole('button', { name: 'Deny' }).click();
  const outcome = other.getByTestId('approval-outcome');
  await expect(outcome).toHaveText('This request is closed. It cannot be decided now.');
  await expect(other.getByText('You approved')).toHaveCount(0);
  await expect(other.getByText('You denied')).toHaveCount(0);
  expect(decisions(harness)).toHaveLength(2);
  expect(ops.approvalState(EXISTING_APPROVAL_ID)).toBe('decided');
});
