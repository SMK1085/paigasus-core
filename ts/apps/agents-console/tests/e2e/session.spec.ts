// SPDX-License-Identifier: Apache-2.0
//
// The session ends before an action (SMA-799 Task 11). An action never redirects: a redirect from an action
// carries no base path and leaves the zone. So a session that is gone gives a result with the text "Sign in
// again" and a link that comes back to the page. Two cases:
//   - The cookie is still in the browser, and the server has dropped the session (it was ended in another
//     browser with the same cookie). The proxy lets the request in, because it checks the cookie only.
//   - The cookie is gone. The proxy answers the POST with the login redirect: this test RECORDS what the user
//     sees, and does not change the proxy.
import type { Page } from '@playwright/test';
import { signIn } from './support/login';
import { expect, test, type Harness } from './support/harness';
import { APPROVALS_TAB_PATH, decisions, EVENT_PATH, open, replayFlags } from './support/ops-page';

/** Ends the session of the signed-in user at the server, and leaves the cookie in `page`'s browser. */
async function endSessionAtServer(page: Page, harness: Harness): Promise<void> {
  const browser = page.context().browser();
  if (browser === null) throw new Error('no browser');
  const other = await browser.newContext({ ignoreHTTPSErrors: true });
  await other.addCookies(await page.context().cookies());
  const tab = await other.newPage();
  await open(tab, harness, '/agents/overview');
  const logout = tab.waitForRequest((request) => request.method() === 'POST' && new URL(request.url()).pathname === '/agents/auth/logout');
  await tab.getByRole('banner').locator('button[aria-haspopup="menu"]').last().click();
  await tab.getByRole('menuitem', { name: 'Sign out' }).click();
  await logout;
  await tab.waitForURL((url) => /^\/agents\/?$/.test(url.pathname));
  await other.close();
}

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
