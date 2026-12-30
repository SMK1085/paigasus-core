// SPDX-License-Identifier: Apache-2.0
//
// R23 (SMA-974 spec § 9): an admin makes an invite link from the Members page, the invited person opens the link
// in a new browser context, logs in, and accepts. The fake IAM keeps the invites and the link tokens per test, so
// create, preview and accept see one state. The fake's call log is shared by every test of the worker, so each
// test counts from `before`. Further tests cover the failure text for a wrong link, the two headers of the accept
// page, the view for another email with its Log out form, and an IAM without `iam.invitation.links`.
import type { Locator, Page } from '@playwright/test';
import { HYDRATION_TIMEOUT_MS } from './support/hydration';
import { signIn, waitForHydration } from './support/login';
import { INVITATIONS_DESCRIPTOR, INVITER_NAME, ORG_ID, ORG_NAME, TEAM_ID } from './support/world';
import { expect, test, type Harness } from './support/harness';

const EMAIL = 'new.person@example.com';
const MEMBERS = `/iam/orgs/${ORG_ID}/members`;
const TEAM_MEMBERS = `/iam/orgs/${ORG_ID}/teams/${TEAM_ID}/members`;
const TOKEN_PATH = /\/iam\/invite\/([A-Za-z0-9_-]{43})$/;

/** The admin opens Members, makes an invite for `email`, and reads the link out of the link view. Done closes the view. */
async function makeInvite(page: Page, harness: Harness, email: string): Promise<{ readonly link: string; readonly token: string }> {
  await signIn(page, harness, MEMBERS);
  await page.getByRole('button', { name: 'Invite', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Invite a person' });
  await dialog.getByLabel('Email').fill(email);
  await dialog.getByRole('button', { name: 'Make invite' }).click();
  const field: Locator = page.getByRole('textbox', { name: 'Invite link' });
  await expect(field).toBeVisible();
  const link = await field.inputValue();
  const token = TOKEN_PATH.exec(link)?.[1];
  if (token === undefined) throw new Error(`the invite link has no token: ${link}`);
  expect(link).toBe(harness.url(`/iam/invite/${token}`));
  await page.getByRole('button', { name: 'Done' }).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  return { link, token };
}

test('R23: an admin makes an invite link, the invited person opens it in a new context, logs in, accepts, and lands on the org (SMA-974)', async ({ page, browser, harness }) => {
  harness.useWorld({ descriptor: INVITATIONS_DESCRIPTOR });
  const before = {
    create: harness.iam.callsTo('invitations.createInvitation').length,
    preview: harness.iam.callsTo('invitations.previewInvitation').length,
    accept: harness.iam.callsTo('invitations.acceptInvitation').length,
  };

  // Step 1: the admin makes the invite and reads the link. The link view stays until Done.
  await signIn(page, harness, MEMBERS);
  await expect(page.getByRole('heading', { name: 'Invited' })).toHaveCount(0);
  await page.getByRole('button', { name: 'Invite', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Invite a person' });
  await dialog.getByLabel('Email').fill(EMAIL);
  await dialog.getByLabel('Role').selectOption('member');
  await dialog.getByRole('button', { name: 'Make invite' }).click();
  const field = page.getByRole('textbox', { name: 'Invite link' });
  await expect(field).toBeVisible();
  const link = await field.inputValue();
  const token = TOKEN_PATH.exec(link)?.[1];
  expect(token, 'the link ends in a token of 43 characters').toBeDefined();
  expect(link.startsWith(`${harness.origin}/iam/invite/`)).toBe(true);
  // Escape does not close the link view: a click outside or Escape would lose the link that IAM shows once.
  await page.keyboard.press('Escape');
  await expect(field).toBeVisible();
  await page.getByRole('button', { name: 'Done' }).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  const created = harness.iam.callsTo('invitations.createInvitation').slice(before.create);
  expect(created).toHaveLength(1);
  expect(created[0]?.request).toMatchObject({ email: EMAIL, roleKey: 'org_member' });

  // Step 2: the Invited list has the row with the day of the link, and it shows no link.
  const row = page.getByRole('row').filter({ hasText: EMAIL });
  await expect(row).toHaveCount(1);
  await expect(row).toContainText(/Made \d{1,2} [A-Z][a-z]{2} \d{4}/);
  await expect(page.getByText(token ?? 'no-token')).toHaveCount(0);

  // Step 3: the invited person opens the link in a NEW context (a new session; SMA-652 never reuses a login page).
  const context = await browser.newContext({ ignoreHTTPSErrors: true });
  try {
    const guest = await context.newPage();
    // The token is a bearer secret. Record every request URL of the login flow: no URL but the invite page itself may hold it
    // (SMA-974 sweep: the login URL, the IdP URLs and the callback URL carry no token).
    const requestedUrls: string[] = [];
    guest.on('request', (request) => requestedUrls.push(request.url()));
    const issued = harness.idp.issued.length;
    await guest.goto(link);
    const loginUrls = requestedUrls.filter((url) => new URL(url).pathname === '/iam/auth/login');
    expect(loginUrls, 'the guest went through the login route').not.toHaveLength(0);
    expect(
      loginUrls.every((url) => new URL(url).search === ''),
      'the login URL has no query',
    ).toBe(true);
    expect(requestedUrls.filter((url) => url.includes(token ?? 'no-token') && new URL(url).pathname !== `/iam/invite/${token ?? ''}`)).toEqual([]);
    expect(harness.idp.issued.length - issued, 'the guest logged in once').toBe(1);
    expect(new URL(guest.url()).pathname).toBe(`/iam/invite/${token ?? ''}`);
    await expect(guest.getByRole('heading', { name: `Join ${ORG_NAME}` })).toBeVisible();
    await expect(guest.getByText(`${INVITER_NAME} invited you`, { exact: false })).toBeVisible();
    await expect(guest.getByText(`The invite is for ${EMAIL}.`, { exact: false })).toBeVisible();
    expect(harness.iam.callsTo('invitations.previewInvitation').slice(before.preview)).toHaveLength(1);
    expect(harness.iam.callsTo('invitations.acceptInvitation').slice(before.accept)).toHaveLength(0);

    // Step 4: Accept on the HYDRATED page. Before hydration the click would be a plain document POST.
    await waitForHydration(guest);
    await guest.getByRole('button', { name: 'Accept' }).click();
    await guest.waitForURL((url) => url.pathname === `/iam/orgs/${ORG_ID}`);
    await expect(guest.getByRole('navigation', { name: 'Primary' })).toBeVisible();
    const accepts = harness.iam.callsTo('invitations.acceptInvitation').slice(before.accept);
    expect(accepts).toHaveLength(1);
    expect(accepts[0]?.request).toMatchObject({ linkToken: token });

    // Step 5: the link works one time. A second visit shows the text for a used link.
    await guest.goto(link);
    await expect(guest.getByText('This link does not work.', { exact: false })).toBeVisible();
    await expect(guest.getByRole('button', { name: 'Accept' })).toHaveCount(0);
  } finally {
    await context.close();
  }
});

test('R23c: a link with one character removed, and a link IAM does not know, show the invalid text, and the short link never reaches IAM (SMA-974)', async ({ page, harness }) => {
  harness.useWorld({ descriptor: INVITATIONS_DESCRIPTOR });
  const { token } = await makeInvite(page, harness, EMAIL);
  const before = harness.iam.callsTo('invitations.previewInvitation').length;

  await page.goto(harness.url(`/iam/invite/${token.slice(0, -1)}`));
  await expect(page.getByRole('heading', { name: 'Invite', exact: true })).toBeVisible();
  await expect(page.getByText('This link does not work.', { exact: false })).toBeVisible();
  expect(harness.iam.callsTo('invitations.previewInvitation')).toHaveLength(before);

  // The right shape with one character changed: IAM answers `invitation-invalid`.
  const other = `${token.slice(0, -1)}${token.endsWith('A') ? 'B' : 'A'}`;
  await page.goto(harness.url(`/iam/invite/${other}`));
  await expect(page.getByText('This link does not work.', { exact: false })).toBeVisible();
  expect(harness.iam.callsTo('invitations.previewInvitation')).toHaveLength(before + 1);
  await expect(page.getByRole('button', { name: 'Accept' })).toHaveCount(0);
});

test('R23d: the accept page answers Referrer-Policy no-referrer and Cache-Control no-store, also on the login redirect (SMA-974)', async ({ page, harness }) => {
  harness.useWorld({ descriptor: INVITATIONS_DESCRIPTOR });
  const { token } = await makeInvite(page, harness, EMAIL);
  const path = `/iam/invite/${token}`;

  // With a session: the page itself.
  const response = await page.goto(harness.url(path));
  expect(response?.status()).toBe(200);
  expect(response?.headers()['referrer-policy']).toBe('no-referrer');
  expect(response?.headers()['cache-control']).toBe('no-store');

  // With no session: the redirect to the login carries both headers too. A request with no cookie takes this path.
  const redirect = await page.context().browser()?.newContext({ ignoreHTTPSErrors: true });
  try {
    if (redirect === undefined) throw new Error('no browser');
    const anonymous = await redirect.request.get(harness.url(path), { maxRedirects: 0 });
    expect([302, 303, 307]).toContain(anonymous.status());
    const login = new URL(anonymous.headers()['location'] ?? '', harness.origin);
    expect(login.pathname).toBe('/iam/auth/login');
    expect(login.search).toBe('');
    expect(login.href).not.toContain(token);
    expect(anonymous.headers()['referrer-policy']).toBe('no-referrer');
    expect(anonymous.headers()['cache-control']).toBe('no-store');
  } finally {
    await redirect?.close();
  }
});

test('R23e: the view for another email shows the text and a Log out form that ends the session, and offers no Accept (SMA-974)', async ({ page, harness }) => {
  harness.useWorld({ descriptor: INVITATIONS_DESCRIPTOR, signedInEmail: 'someone.else@example.com' });
  const { token } = await makeInvite(page, harness, EMAIL);
  const accepts = harness.iam.callsTo('invitations.acceptInvitation').length;

  await page.goto(harness.url(`/iam/invite/${token}`));
  await waitForHydration(page);
  await expect(page.getByRole('heading', { name: `Join ${ORG_NAME}` })).toBeVisible();
  await expect(page.locator('main p[role="alert"]')).toContainText(`This invite is for ${EMAIL}.`);
  await expect(page.getByRole('button', { name: 'Accept' })).toHaveCount(0);

  const logout = page.waitForRequest((request) => request.method() === 'POST' && new URL(request.url()).pathname === '/iam/auth/logout');
  await page.getByRole('button', { name: 'Log out' }).click();
  await logout;
  await page.waitForURL((url) => /^\/iam\/?$/.test(url.pathname));
  expect((await page.context().cookies()).filter((cookie) => cookie.name === '__Host-pgs_sid')).toEqual([]);
  expect(harness.iam.callsTo('invitations.acceptInvitation')).toHaveLength(accepts);
});

test('R23f: an IAM without iam.invitation.links shows no Invite button and the accept page says that invites are not available (SMA-974)', async ({ page, harness }) => {
  await signIn(page, harness, MEMBERS);
  await expect(page.getByRole('button', { name: 'Add a member' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Invite', exact: true })).toHaveCount(0);
  const before = harness.iam.callsTo('invitations.previewInvitation').length;
  await page.goto(harness.url(`/iam/invite/${'A'.repeat(43)}`));
  await expect(page.getByText('Invites are not available.')).toBeVisible();
  expect(harness.iam.callsTo('invitations.previewInvitation')).toHaveLength(before);
});

test('R23b: the org picker of the Invite dialog shows only the not-found text after a missing email, and no invite choice, when IAM offers invite links (SMA-974)', async ({ page, harness }) => {
  harness.useWorld({ descriptor: INVITATIONS_DESCRIPTOR });
  await signIn(page, harness, TEAM_MEMBERS);
  const before = harness.iam.callsTo('invitations.createInvitation').length;

  // With invite links, the Invite button replaces Add a member. At a team it also adds a member of the parent org.
  await page.getByRole('button', { name: 'Invite', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Invite a person' });
  await dialog.getByRole('radio', { name: 'Someone in this organization' }).check();
  const form = dialog.getByRole('form', { name: 'Add member' });
  await form.getByLabel('User').fill(EMAIL);
  await page.getByRole('option', { name: `Find ${EMAIL}` }).click();

  await expect(
    form.getByText('No user in this organization has this email, or this organization, team or project no longer exists. To add a person outside this organization, use Invite by email.'),
  ).toBeVisible();
  // The old invite choice (SMA-930) must not come back inside the add form: no radio, no Invite button, no invite form.
  await expect(form.getByRole('radio')).toHaveCount(0);
  await expect(form.getByRole('button', { name: /invite/i })).toHaveCount(0);
  await expect(dialog.getByRole('form', { name: 'Invite a person' })).toHaveCount(0);
  await expect(form.getByRole('button', { name: 'Add member', exact: true })).toBeDisabled();
  expect(harness.iam.callsTo('invitations.createInvitation')).toHaveLength(before);
});

// The Accept button stays disabled until React hydrates: a click before that would be a plain document POST, not a Server
// Action call (SMA-974 sweep). The test blocks the client chunks, so the page cannot hydrate, and then lets them load.
test('R23g: the Accept button is disabled while the client JavaScript is blocked, and enabled after the page hydrates (SMA-974)', async ({ page, browser, harness }) => {
  harness.useWorld({ descriptor: INVITATIONS_DESCRIPTOR });
  const { link } = await makeInvite(page, harness, EMAIL);
  const before = harness.iam.callsTo('invitations.acceptInvitation').length;

  const context = await browser.newContext({ ignoreHTTPSErrors: true });
  try {
    const guest = await context.newPage();
    const chunks = '**/_next/static/**/*.js';
    await guest.route(chunks, (route) => route.abort());
    await guest.goto(link);
    await expect(guest.getByRole('heading', { name: `Join ${ORG_NAME}` })).toBeVisible();
    const accept = guest.getByRole('button', { name: 'Accept' });
    await expect(accept).toBeVisible();
    // Server-rendered markup: disabled. The load event has fired, so a hydrated page would show the marker by now.
    await guest.waitForLoadState('load', { timeout: HYDRATION_TIMEOUT_MS });
    await expect(accept).toBeDisabled();
    await expect(guest.locator('html[data-hydrated="true"]')).toHaveCount(0);
    expect(harness.iam.callsTo('invitations.acceptInvitation')).toHaveLength(before);

    await guest.unroute(chunks);
    await guest.reload();
    await waitForHydration(guest);
    await expect(guest.getByRole('button', { name: 'Accept' })).toBeEnabled();
  } finally {
    await context.close();
  }
});
