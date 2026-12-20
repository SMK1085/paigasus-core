// SPDX-License-Identifier: Apache-2.0
//
// The goal of SMA-799 in a real browser (spec § 6): an operator finds a dead event, replays it, and
// approves the call that the replay deferred. The fake host moves its state as the real host does: a
// replay makes the event pending, two reads answer pending, the next read answers done with one open
// approval, and a decision closes it. The test reads the CALLS of the fake host: exactly one replay and
// one decision, with the bearer of the session.
import { signIn } from './support/login';
import { expect, test } from './support/harness';
import { INBOX_A_AGENT_NAME, INBOX_A_PRN, EVENT_ID, NEW_APPROVAL_ID } from './support/ops-world';
import { decisions, hostCalls, ORG_PATH, replayFlags } from './support/ops-page';

test('an owner finds a dead event, replays it, and approves the call that waits', async ({ page, harness }) => {
  const { accessToken } = await signIn(page, harness, ORG_PATH);
  await page.evaluate(() => {
    document.documentElement.dataset['e2eMark'] = 'kept';
  });

  // The org page lists the inbox that needs attention. Its dead-event count leads to the dead events.
  const row = page.getByTestId('attention-table').locator('tbody tr', { hasText: INBOX_A_AGENT_NAME });
  await expect(row).toHaveCount(1);
  await row.getByRole('link', { name: INBOX_A_AGENT_NAME }).click();
  await expect(page.getByTestId('event-table')).toBeVisible();
  const replay = page.getByTestId('replay-button');
  await expect(replay).toBeEnabled();

  // The first dialog says what a replay does. The submit sends the event and the flag false.
  await replay.click();
  await expect(page.getByRole('dialog')).toContainText('A tool call that already ran can run again.');
  await page.getByTestId('replay-confirm').click();

  // The page stays. The progress shows, and then the end of the run, with the count of the approvals.
  const progress = page.getByTestId('replay-progress');
  await expect(progress).toHaveAttribute('data-kind', 'pending');
  await expect(progress).toHaveAttribute('data-kind', 'done', { timeout: 30_000 });
  await expect(page.getByTestId('replay-approvals')).toHaveText('1 call waits for your approval');
  expect(replayFlags(harness)).toEqual([false]);
  expect(hostCalls(harness, 'ReplayInboxEvent')).toHaveLength(1);
  const replayCall = hostCalls(harness, 'ReplayInboxEvent')[0];
  expect(replayCall?.authorization).toBe(`Bearer ${accessToken}`);
  expect((replayCall?.request as { inboxPrn: string; eventId: string }).inboxPrn).toBe(INBOX_A_PRN);
  expect((replayCall?.request as { eventId: string }).eventId).toBe(EVENT_ID);

  // "Go to the approvals" is a client navigation of the zone, to the approvals tab of the inbox.
  await page.getByRole('link', { name: 'Go to the approvals' }).click();
  await expect(page.getByTestId('inbox-tab-content')).toHaveAttribute('data-tab', 'approvals');
  await expect(page.getByTestId('pending-approval')).toHaveCount(1);
  await expect(page.locator('html')).toHaveAttribute('data-e2e-mark', 'kept');

  const approve = page.getByRole('button', { name: 'Approve' });
  await expect(approve).toBeEnabled();
  await approve.click();
  await expect(page.getByTestId('approval-outcome')).toHaveText('You approved this request. The agent continues the run.');

  // The host got one decision, for the approval that the replay made, from this session.
  const sent = decisions(harness);
  expect(sent).toHaveLength(1);
  expect(sent[0]).toMatchObject({ approvalId: NEW_APPROVAL_ID, inboxPrn: INBOX_A_PRN, authorization: `Bearer ${accessToken}` });
  expect(replayFlags(harness)).toEqual([false]);
});
