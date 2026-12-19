// SPDX-License-Identifier: Apache-2.0
//
// The login flow under the /agents basePath: the proxy, /auth/login, the redirect_uri of the callback,
// and requireSession().
import { redirectChain, signIn } from './support/login';
import { expect, test } from './support/harness';
import { ORG_ID, ORG_NAME } from './support/world';

test('an anonymous visit to an organization page goes to the IdP and returns to the same page', async ({ page, harness }) => {
  const path = `/agents/orgs/${ORG_ID}`;

  // signIn() asserts that the final path is `path`.
  const { accessToken, response } = await signIn(page, harness, path);

  expect(response.status()).toBe(200);
  await expect(page.getByRole('heading', { level: 1, name: ORG_NAME })).toBeVisible();
  const hops = (await redirectChain(response)).map((hop) => ({ origin: hop.url.origin, pathname: hop.url.pathname }));
  expect(hops).toEqual([
    { origin: harness.origin, pathname: path },
    { origin: harness.origin, pathname: '/agents/auth/login' },
    { origin: new URL(harness.idp.issuer).origin, pathname: '/authorize' },
    { origin: harness.origin, pathname: '/agents/auth/callback' },
    { origin: harness.origin, pathname: path },
  ]);
  // The first call to IAM with the token of THIS login is WhoAmI, which makes the principal. The filter
  // is necessary: harness.iam.calls holds the calls of every test of this worker.
  expect(harness.iam.calls.filter((call) => call.token === accessToken)[0]?.method).toBe('authn.whoAmI');
});

test('after sign-out, a protected page needs a login again', async ({ page, harness }) => {
  await signIn(page, harness, '/agents/overview');
  const logout = page.waitForRequest((request) => request.method() === 'POST' && new URL(request.url()).pathname === '/agents/auth/logout');

  // The user menu is the last menu trigger in the header.
  await page.getByRole('banner').locator('button[aria-haspopup="menu"]').last().click();
  await page.getByRole('menuitem', { name: 'Sign out' }).click();
  const request = await logout;
  // waitForRequest resolves when the browser SENDS the POST. When the public page is current, the
  // response that clears the cookie has arrived.
  await page.waitForURL((url) => /^\/agents\/?$/.test(url.pathname));
  expect((await request.response())?.status()).toBe(302);
  expect((await page.context().cookies()).filter((cookie) => cookie.name === '__Host-pgs_sid')).toEqual([]);

  // NOT page.goto(): the fake IdP approves every login, so a navigation completes a NEW login and
  // proves nothing. `maxRedirects: 0` stops at the first hop, the redirect to the login route.
  const again = await page.request.get(harness.url('/agents/overview'), { maxRedirects: 0 });
  expect([302, 303, 307]).toContain(again.status());
  expect(new URL(again.headers()['location'] ?? '', harness.origin).pathname).toBe('/agents/auth/login');
});
