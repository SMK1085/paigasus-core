// SPDX-License-Identifier: Apache-2.0
//
// The session ends before an action (SMA-799 Task 11). An action never redirects: a redirect from an action
// carries no base path and leaves the zone. So a session that is gone gives a result with the text "Sign in
// again" and a link that comes back to the page. Two cases:
//   - The cookie is still in the browser, and the server has dropped the session (it was ended in another
//     browser with the same cookie). The proxy lets the request in, because it checks the cookie only.
//   - The cookie is gone. The proxy answers the POST with the login redirect: this test RECORDS what the user
//     sees, and does not change the proxy.
import { signIn } from './support/login';
import { expect, test } from './support/harness';
import { APPROVALS_TAB_PATH, decisions, EVENT_PATH, MEMORY_TAB_PATH, memoryPuts, open, replayFlags } from './support/ops-page';
import { endSessionAtServer } from './support/session';

test('a replay after the session ended at the server gives the sign-in text and a link back, and no call to the host', async ({ page, harness }) => {
  const ops = harness.useWorld();
  await signIn(page, harness, EVENT_PATH);
  await endSessionAtServer(page, harness);
  // The cookie of this browser is still there.
  expect((await page.context().cookies()).some((cookie) => cookie.name === '__Host-pgs_sid')).toBe(true);

  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  const failure = page.getByTestId('replay-failure');
  await expect(failure).toContainText('Your session ended. Sign in again to replay.');
  expect(ops.calls('ReplayInboxEvent')).toHaveLength(0);

  // The link leads through the login and back to this event page. The replay button works there.
  await failure.getByRole('link', { name: 'Sign in again' }).click();
  await page.waitForURL((url) => url.pathname === EVENT_PATH);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  await expect(page.getByTestId('replay-progress')).toBeVisible();
  expect(replayFlags(harness)).toEqual([false]);
});

test('a memory save after the session ended keeps the draft, says so, and sends no write to the host', async ({ page, harness }) => {
  harness.useWorld();
  await signIn(page, harness, '/agents/overview');
  await open(page, harness, MEMORY_TAB_PATH);
  await page.getByTestId('memory-open').filter({ hasText: '/profile.md' }).click();
  await page.getByTestId('memory-textarea').fill('my draft\n');
  await endSessionAtServer(page, harness);

  await page.getByTestId('memory-save').click();
  const failure = page.getByTestId('memory-problem');
  await expect(failure).toHaveAttribute('data-problem', 'session-ended');
  await expect(failure).toHaveText('Your session ended. Your text is still here. Sign in again in a new tab, then save.');
  await expect(page.getByTestId('memory-textarea')).toHaveValue('my draft\n');
  await expect(page.getByTestId('console-error')).toHaveCount(0);
  expect(memoryPuts(harness)).toHaveLength(0);
});

test('a decision after the session ended at the server gives the sign-in text and a link back', async ({ page, harness }) => {
  harness.useWorld({ ops: { existingApproval: true } });
  await signIn(page, harness, '/agents/overview');
  await open(page, harness, APPROVALS_TAB_PATH);
  await endSessionAtServer(page, harness);

  await expect(page.getByRole('button', { name: 'Approve' })).toBeEnabled();
  await page.getByRole('button', { name: 'Approve' }).click();
  const failure = page.getByTestId('approval-failure');
  await expect(failure).toContainText('Your session ended. Sign in again to decide.');
  expect(decisions(harness)).toHaveLength(0);

  await failure.getByRole('link', { name: 'Sign in again' }).click();
  await page.waitForURL((url) => url.pathname === new URL(harness.url(APPROVALS_TAB_PATH)).pathname);
  await expect(page.getByRole('button', { name: 'Approve' })).toBeEnabled();
});

test('a replay with no session cookie: the user stays on the page, sees a truthful text, and Reload leads through the login', async ({ page, harness }) => {
  const ops = harness.useWorld();
  await signIn(page, harness, EVENT_PATH);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.context().clearCookies();

  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  // RECORDED (measured): the proxy answers the action POST with the redirect to the login route (see
  // tests/unit/proxy.test.ts). The user stays on the event page and sees the unknown-result text with a Reload
  // link, and not the error page: the action call fails in the browser, and replayOrUnknown turns that into
  // this text. The host got no call, so the text is cautious, not wrong. It is less helpful than "Sign in
  // again". The Reload link leads to the login at once, because the document request has no cookie.
  const failure = page.getByTestId('replay-failure');
  await expect(failure).toContainText('The result is not known. Reload to see the state.');
  await expect(page.getByTestId('console-error')).toHaveCount(0);
  expect(new URL(page.url()).pathname).toBe(EVENT_PATH);
  expect(ops.calls('ReplayInboxEvent')).toHaveLength(0);
  // The Reload link is a document load. With no cookie the proxy sends it to the login, and the fake IdP
  // approves at once, so the user lands on the event page again with a new session.
  await failure.getByRole('link', { name: 'Reload' }).click();
  await page.waitForURL((url) => url.pathname === EVENT_PATH);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
});

test('a session that ends while the poller asks gives the sign-in text for the progress, and a link back', async ({ page, harness }) => {
  const ops = harness.useWorld({ ops: { pendingReads: 1_000 } });
  await page.clock.install();
  await signIn(page, harness, EVENT_PATH);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  await expect(page.getByTestId('replay-progress')).toBeVisible();
  expect(ops.calls('ReplayInboxEvent')).toHaveLength(1);

  // The session ends in another browser. The next ask of the poller has no session.
  await endSessionAtServer(page, harness);
  const reads = ops.calls('GetInboxEvent').length;
  await expect
    .poll(
      async () => {
        await page.clock.fastForward(3_000);
        return await page.getByTestId('replay-progress').getAttribute('data-kind');
      },
      { timeout: 15_000, intervals: [100] },
    )
    .toBe('failure');
  const progress = page.getByTestId('replay-progress');
  await expect(progress).toContainText('Your session ended. Sign in again to see the progress.');
  await expect(progress.getByRole('link', { name: 'Sign in again' })).toBeVisible();
  // The ask never reached the host, and the poller does not loop.
  expect(ops.calls('GetInboxEvent')).toHaveLength(reads);
  await page.clock.fastForward(30_000);
  expect(ops.calls('GetInboxEvent')).toHaveLength(reads);
});
