// SPDX-License-Identifier: Apache-2.0
//
// SMA-928 journeys: the Root user directory, the exact-email lookup in "Add member", and the audit
// record of that lookup. Every journey logs in as the one Root user, `paigasus-kind-root`, with a
// fresh browser context per test (a Keycloak tab is never reused between logins, SMA-652). The
// non-Root org-admin scoped path is proven by the IAM transport tests (`grpc_users.rs`,
// `http_users.rs`), because kind has no way to grant `org_admin` without new test infrastructure
// (SMA-928 ruling R12).
import { expect, test } from '@playwright/test';
import { loginAt, waitForHydration } from '../support/login';

const ROOT_USER = 'paigasus-kind-root';
const ROOT_EMAIL = 'paigasus-kind-root@paigasus.test';
const MISSING_EMAIL = 'nobody-sma928@paigasus.test';

test.describe.serial('SMA-928 user search', () => {
  test('Root searches a user from the Users nav entry', async ({ page }) => {
    await loginAt(page, '/iam/orgs', ROOT_USER);
    await page.getByRole('navigation').getByRole('link', { name: 'Users', exact: true }).click();
    await page.waitForURL((url) => url.pathname === '/iam/users');

    await page.getByRole('searchbox', { name: 'Search users' }).fill(ROOT_EMAIL);
    await page.getByRole('button', { name: 'Search' }).click();
    await page.waitForURL((url) => url.pathname === '/iam/users' && url.searchParams.get('q') === ROOT_EMAIL);

    const row = page.getByRole('row').filter({ hasText: ROOT_EMAIL });
    await expect(row).toHaveCount(1);
    // The display name is the `name` claim or, without it, the email local part (lowercase).
    // The first cell is the display name and the second is the email (`users/page.tsx`). Check the first cell only.
    await expect(row.getByRole('cell').first()).toHaveText(/root/i);
  });

  test('Root looks up an email that has no user, and the audit page shows the lookup', async ({ page }) => {
    await loginAt(page, '/iam/orgs', ROOT_USER);
    const slug = `sma928-${Date.now().toString(36)}`;
    await page.getByRole('button', { name: 'Add organization' }).click();
    const form = page.getByRole('dialog').getByRole('form', { name: 'Create organization' });
    await form.getByLabel('Slug').fill(slug);
    await form.getByLabel('Name').fill(`SMA-928 ${slug}`);
    await form.getByRole('button', { name: 'Create' }).click();
    await page
      .getByRole('region', { name: 'All organizations' })
      .getByRole('link', { name: `SMA-928 ${slug}` })
      .click();
    await page.waitForURL((url) => /^\/iam\/orgs\/[^/]+$/.test(url.pathname));
    const orgId = new URL(page.url()).pathname.split('/').at(-1) ?? '';
    expect(orgId).not.toBe('');

    // SMA-974: the org page has no user search any more. A team page does: Root picks "Someone in this organization".
    await page.goto(`/iam/orgs/${orgId}/teams`);
    await waitForHydration(page);
    await page.getByRole('button', { name: 'Create team', exact: true }).click();
    const team = page.getByRole('dialog').getByRole('form', { name: 'Create team' });
    await team.getByLabel('Slug').fill(`t-${slug}`);
    await team.getByLabel('Name').fill(`Team ${slug}`);
    await team.getByRole('button', { name: 'Create' }).click();
    await page.getByRole('link', { name: `Team ${slug}` }).click();
    await page.waitForURL((url) => /\/teams\/[^/]+$/.test(url.pathname));
    await page.goto(`${new URL(page.url()).pathname}/members`);
    await waitForHydration(page);
    await page.getByRole('button', { name: 'Invite', exact: true }).click();
    await page.getByRole('radio', { name: 'Someone in this organization' }).check();
    const add = page.getByRole('form', { name: 'Add member' });
    await add.getByLabel('User').fill(MISSING_EMAIL);
    await page.getByRole('option', { name: `Find ${MISSING_EMAIL}` }).click();
    await expect(add.getByText(/^No user in this organization has this email/)).toBeVisible();

    await page.goto('/iam/audit');
    await waitForHydration(page);
    const rows = page.getByRole('row').filter({ hasText: 'LookupUserForMembership' }).filter({ hasText: orgId });
    await expect(rows.first()).toBeVisible();
  });
});
