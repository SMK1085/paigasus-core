// SPDX-License-Identifier: Apache-2.0
//
// AC 1. The login flows under the /iam basePath (spec § 7.1): the proxy, /auth/login, the callback's
// redirect_uri, and requireSession(). And the provisioning call (spec § 4.5):
// IAM provisions a principal only inside a bearer-enforced call. WhoAmI IS that call (SMA-632),
// so the login makes one gRPC call where it used to make two.
import { ORG_NAME, OTHER_PROJECT_NAME, TEAM_NAME } from './support/world';
import { redirectChain, signIn } from './support/login';
import { expect, test } from './support/harness';

test('R2: an unauthenticated /iam/orgs logs in through the IdP and lands on "Your organizations" (AC 1)', async ({ page, harness }) => {
  const { accessToken, response } = await signIn(page, harness);

  const chain = await redirectChain(response);
  const idpOrigin = new URL(harness.idp.issuer).origin;
  const hops = chain.map(({ url }) => (url.origin === idpOrigin ? 'idp' : url.pathname)).filter((hop, index, all) => hop !== 'idp' || all[index - 1] !== 'idp');
  expect(hops).toEqual(['/iam/orgs', '/iam/auth/login', 'idp', '/iam/auth/callback', '/iam/orgs']);
  expect([302, 303, 307]).toContain(chain[0]?.status);
  // A page with no token in its path keeps the target in the login query. Only the invite page uses the cookie.
  expect(chain[1]?.url.searchParams.get('returnTo')).toBe('/iam/orgs');

  // Spec § 7.1 part 3: the token request's redirect_uri equals the authorization request's.
  const callback = harness.url('/iam/auth/callback');
  expect(harness.idp.authorizeRedirectUris.at(-1)).toBe(callback);
  expect(harness.idp.tokenRedirectUris.at(-1)).toBe(callback);

  const scopes = page.getByRole('region', { name: 'Your organizations' });
  await expect(scopes.getByRole('link', { name: ORG_NAME })).toBeVisible();
  await expect(scopes.getByRole('link', { name: TEAM_NAME })).toBeVisible();
  // From ListRoleGrants: the default descriptor reports iam.authz.cedar.
  await expect(scopes.getByRole('link', { name: OTHER_PROJECT_NAME })).toBeVisible();

  // WhoAmI also answers the memberships myScopes() renders (SMA-632), so no separate Introspect
  // call follows it — the visible scopes above already prove the data flowed through this call.
  const mine = harness.iam.calls.filter((call) => call.token === accessToken);
  expect(mine[0]?.method).toBe('authn.whoAmI');

  // The login callback's own IAM calls carry the id proxy.ts minted for the callback request
  // (final whole-branch review, minor 4). Before the fix lib/auth.ts sent none, so a login-time
  // failure could not be joined to the request. /auth/callback is a PUBLIC path, which makes the
  // middleware allow it, not skip the header.
  expect(mine[0]?.correlationId).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/);
});

test('R3: a first-time identity that IAM has never seen lands on the same screen (AC 1)', async ({ page, harness }) => {
  harness.useWorld({ memberships: false, allow: [] });

  const { accessToken } = await signIn(page, harness);

  expect(harness.iam.provisioned.has(accessToken)).toBe(true);
  const mine = harness.iam.calls.filter((call) => call.token === accessToken);
  const firstProvisioning = mine.findIndex((call) => call.method === 'authn.whoAmI');
  expect(firstProvisioning).toBe(0);

  const scopes = page.getByRole('region', { name: 'Your organizations' });
  await expect(scopes.getByText('You have no organizations yet')).toBeVisible();
  await expect(page.getByRole('region', { name: 'All organizations' })).toHaveCount(0);
  await expect(page.getByRole('form', { name: 'Create organization' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Add organization' })).toHaveCount(0);
});

test('R12: sign out posts /iam/auth/logout, and /iam/orgs then redirects to login again (AC 1)', async ({ page, harness }) => {
  // The fake IdP's arrays are worker-scoped, so earlier tests left entries in them. Only the entries
  // added after these marks belong to this test.
  const idTokensBefore = harness.idp.idTokens.length;
  const hintsBefore = harness.idp.endSessionHints.length;
  await signIn(page, harness);
  const logout = page.waitForRequest((request) => request.method() === 'POST' && new URL(request.url()).pathname === '/iam/auth/logout');

  // The user menu is the LAST menu trigger in the header (the org switcher comes before it).
  await page.getByRole('banner').locator('button[aria-haspopup="menu"]').last().click();
  await page.getByRole('menuitem', { name: 'Sign out' }).click();
  const request = await logout;
  // waitForRequest resolves when the POST is SENT, and waitForLoadState() would resolve at once (the
  // old page is loaded). So wait for the post-logout page instead: handleLogout clears
  // __Host-pgs_sid in its 302 to the IdP's end_session_endpoint (after it revokes at the IdP), and
  // the fake IdP sends the browser back to `${PAIGASUS_PUBLIC_ORIGIN}/iam/`. When that URL is
  // current, the clearing response has arrived.
  await page.waitForURL((url) => /^\/iam\/?$/.test(url.pathname));
  expect((await request.response())?.status()).toBe(302);

  // SMA-681 AC 1, in a REQUIRED tier: the end-session request carried the login ID token as
  // id_token_hint. The fake IdP issues no ID token on a refresh, so this login issued exactly one.
  // J1 (tests/cluster/journeys/auth-roundtrip.spec.ts) proves the same against Keycloak, in the
  // chart job, which is not a required check.
  const newIdTokens = harness.idp.idTokens.slice(idTokensBefore);
  expect(newIdTokens, 'this login made the fake IdP issue exactly one id_token').toHaveLength(1);
  const newHints = harness.idp.endSessionHints.slice(hintsBefore);
  expect(newHints, 'this logout made exactly one end-session request').toHaveLength(1);
  expect(newHints[0], 'the end-session request carries the login id_token as id_token_hint').toBe(newIdTokens[0]);

  expect((await page.context().cookies()).filter((cookie) => cookie.name === '__Host-pgs_sid')).toEqual([]);
  const again = await page.request.get(harness.url('/iam/orgs'), { maxRedirects: 0 });
  expect([302, 303, 307]).toContain(again.status());
  expect(new URL(again.headers()['location'] ?? '', harness.origin).pathname).toBe('/iam/auth/login');
});
