// SPDX-License-Identifier: Apache-2.0
//
// Ends a session at the server and keeps its cookie in the browser (SMA-799 Task 12).
import type { Page } from '@playwright/test';
import type { Harness } from './harness';
import { open } from './ops-page';

/** Ends the session of the signed-in user at the server, and leaves the cookie in `page`'s browser. */
export async function endSessionAtServer(page: Page, harness: Harness): Promise<void> {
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
