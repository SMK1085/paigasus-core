// SPDX-License-Identifier: Apache-2.0
//
// SMA-930 journey: Root invites an email before its first login, and the person who logs in with that
// email sees the organization. The invited user is `paigasus-kind-invited` (ci/kind/realm/paigasus-realm.json).
// It has a verified email, and the kind IAM has one issuer, so a first login can accept an invite.
//
// THIS JOURNEY RUNS ONCE PER CLUSTER. The first login of `paigasus-kind-invited` makes its user row, and IAM
// then refuses an invite for that email (`user-already-exists`). No other spec may log in as this user.
// There is no retry: `tests/cluster/playwright.config.ts` sets `retries: 0`, and every CI job makes a new
// cluster, so a re-run of the job starts with no user. A second run on the SAME cluster (a local re-run) cannot
// pass. It does not fail with a vague timeout: the lookup finds the user, and the spec stops at once with
// ALREADY_LOGGED_IN below.
//
// Each login uses its own browser context, and a Keycloak page is never reused (SMA-652).
import { expect, test } from '@playwright/test';
import { CONSOLE_HOST, loginAt, waitForHydration } from '../support/login';

const ROOT_USER = 'paigasus-kind-root';
const INVITED_USER = 'paigasus-kind-invited';
const INVITED_EMAIL = 'paigasus-kind-invited@paigasus.test';
const ALREADY_LOGGED_IN = `${INVITED_USER} already has a user row on this cluster, so IAM refuses an invite for ${INVITED_EMAIL}. This journey runs once per cluster: run 'ci/kind/run.sh down' and 'ci/kind/run.sh up' for a new cluster.`;

test('SMA-930: Root invites an email, and the person sees the organization after the first login', async ({ page, browser }) => {
  // Step 1: Root makes an organization.
  await loginAt(page, '/iam/orgs', ROOT_USER);
  const slug = `sma930-${Date.now().toString(36)}`;
  const orgName = `SMA-930 ${slug}`;
  await page.getByRole('button', { name: 'Add organization' }).click();
  const create = page.getByRole('dialog').getByRole('form', { name: 'Create organization' });
  await create.getByLabel('Slug').fill(slug);
  await create.getByLabel('Name').fill(orgName);
  await create.getByRole('button', { name: 'Create' }).click();
  await page.getByRole('region', { name: 'All organizations' }).getByRole('link', { name: orgName }).click();
  await page.waitForURL((url) => /^\/iam\/orgs\/[^/]+$/.test(url.pathname));
  const orgId = new URL(page.url()).pathname.split('/').at(-1) ?? '';
  expect(orgId).not.toBe('');

  // Step 2: Root looks up the email. A user with this email means that an earlier run on this cluster
  // already logged in as the invited user.
  await page.goto(`/iam/orgs/${orgId}/members`);
  await waitForHydration(page);
  await page.getByRole('button', { name: 'Add a member' }).click();
  const add = page.getByRole('form', { name: 'Add member' });
  await add.getByLabel('User').fill(INVITED_EMAIL);
  // On a reused cluster the search finds the user, and the picker shows no `Find` option. Wait for either option.
  const find = page.getByRole('option', { name: `Find ${INVITED_EMAIL}` });
  const known = page.getByRole('option', { name: new RegExp(`<${INVITED_EMAIL}>`, 'i') });
  await expect.poll(async () => (await find.count()) + (await known.count())).toBeGreaterThan(0);
  if ((await find.count()) === 0) throw new Error(ALREADY_LOGGED_IN);
  await find.click();
  const radio = add.getByRole('radio', { name: `Invite ${INVITED_EMAIL}` });
  // A miss shows the radio. A hit puts `Name <email>` in the box instead of the typed email.
  await expect.poll(async () => (await radio.count()) > 0 || /</.test(await add.getByLabel('User').inputValue())).toBe(true);
  if ((await radio.count()) === 0) throw new Error(ALREADY_LOGGED_IN);

  // Step 3: Root invites the email as an org member.
  await expect(radio).toBeChecked();
  await add.getByLabel('Role').selectOption('member');
  await add.getByRole('button', { name: 'Invite', exact: true }).click();
  const invited = page.getByRole('region', { name: 'Invited' });
  await expect(invited.getByRole('row').filter({ hasText: INVITED_EMAIL })).toContainText('Org member');
  await expect(invited.getByRole('row').filter({ hasText: INVITED_EMAIL })).toContainText('Expires');

  // Step 4: the invited person logs in for the first time, in a new context, and sees the organization.
  const context = await browser.newContext({ baseURL: `https://${CONSOLE_HOST}`, ignoreHTTPSErrors: true });
  try {
    const guest = await context.newPage();
    await loginAt(guest, '/iam/orgs', INVITED_USER);
    await expect(guest.getByRole('region', { name: 'Your organizations' }).getByRole('link', { name: orgName })).toBeVisible();
  } finally {
    await context.close();
  }
});
