// SPDX-License-Identifier: Apache-2.0
//
// SMA-974 journey: Root makes an organization and an invite link for an email, and the person who logs in with
// that email opens the link, accepts, and sees the organization. The invited user is `paigasus-kind-invited`
// (ci/kind/realm/paigasus-realm.json). It has a verified email, which IAM needs to accept an invite.
//
// The journey needs no fresh cluster. IAM matches an invite to the email that the person logs in with when the
// person accepts, so it does not matter whether `paigasus-kind-invited` has a user row. Each run makes its own
// organization with its own slug. A second run on the same cluster passes.
//
// Each login uses its own browser context, and a Keycloak page is never reused (SMA-652). The link is read out
// of the link view of the dialog. This journey is the first run of the link flow against a real IAM and a real
// Keycloak: the e2e tier (tests/e2e/invites.spec.ts) covers it with fakes.
import { expect, test } from '@playwright/test';
import { CONSOLE_HOST, loginAt, waitForHydration } from '../support/login';

const ROOT_USER = 'paigasus-kind-root';
const INVITED_USER = 'paigasus-kind-invited';
const INVITED_EMAIL = 'paigasus-kind-invited@paigasus.test';

test('SMA-974: Root makes an invite link, and the invited person accepts it and sees the organization', async ({ page, browser }) => {
  // Step 1: Root makes an organization.
  await loginAt(page, '/iam/orgs', ROOT_USER);
  const slug = `sma974-${Date.now().toString(36)}`;
  const orgName = `SMA-974 ${slug}`;
  await page.getByRole('button', { name: 'Add organization' }).click();
  const create = page.getByRole('dialog').getByRole('form', { name: 'Create organization' });
  await create.getByLabel('Slug').fill(slug);
  await create.getByLabel('Name').fill(orgName);
  await create.getByRole('button', { name: 'Create' }).click();
  await page.getByRole('region', { name: 'All organizations' }).getByRole('link', { name: orgName }).click();
  await page.waitForURL((url) => /^\/iam\/orgs\/[^/]+$/.test(url.pathname));
  const orgId = new URL(page.url()).pathname.split('/').at(-1) ?? '';
  expect(orgId).not.toBe('');

  // Step 2: Root makes an invite for the email as an org member, and reads the link out of the link view.
  await page.goto(`/iam/orgs/${orgId}/members`);
  await waitForHydration(page);
  await page.getByRole('button', { name: 'Invite', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Invite a person' });
  await dialog.getByLabel('Email').fill(INVITED_EMAIL);
  await dialog.getByLabel('Role').selectOption('member');
  await dialog.getByRole('button', { name: 'Make invite' }).click();
  const field = page.getByRole('textbox', { name: 'Invite link' });
  await expect(field).toBeVisible();
  const link = new URL(await field.inputValue());
  expect(link.hostname).toBe(CONSOLE_HOST);
  expect(link.pathname).toMatch(/^\/iam\/invite\/[A-Za-z0-9_-]{43}$/);
  await page.getByRole('button', { name: 'Done' }).click();
  const invited = page.getByRole('region', { name: 'Invited' });
  await expect(invited.getByRole('row').filter({ hasText: INVITED_EMAIL })).toContainText(/Made \d{1,2} [A-Z][a-z]{2} \d{4}/);

  // Step 3: the invited person logs in through the link, in a new context, and accepts on the hydrated page.
  const context = await browser.newContext({ baseURL: `https://${CONSOLE_HOST}`, ignoreHTTPSErrors: true });
  try {
    const guest = await context.newPage();
    await loginAt(guest, link.pathname, INVITED_USER);
    await expect(guest.getByRole('heading', { name: `Join ${orgName}` })).toBeVisible();
    await guest.getByRole('button', { name: 'Accept' }).click();
    await guest.waitForURL((url) => url.pathname === `/iam/orgs/${orgId}`);

    // Step 4: "Your organizations" shows the organization.
    await guest.goto('/iam/orgs');
    await waitForHydration(guest);
    await expect(guest.getByRole('region', { name: 'Your organizations' }).getByRole('link', { name: orgName })).toBeVisible();
  } finally {
    await context.close();
  }
});
