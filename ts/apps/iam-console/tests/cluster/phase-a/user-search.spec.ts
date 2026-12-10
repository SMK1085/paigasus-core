// SPDX-License-Identifier: Apache-2.0
//
// SMA-928 journeys: the Root user directory, the exact-email lookup in "Add member", and the audit
// record of that lookup. Every journey logs in as the one Root user, `paigasus-kind-root`, with a
// fresh browser context per test (a Keycloak tab is never reused between logins, SMA-652). The
// non-Root org-admin scoped path is proven by the IAM transport tests (`grpc_users.rs`,
// `http_users.rs`), because kind has no way to grant `org_admin` without new test infrastructure
// (SMA-928 ruling R12).
import { expect, test } from '@playwright/test';
import { loginAt } from '../support/login';

const ROOT_USER = 'paigasus-kind-root';
const ROOT_EMAIL = 'paigasus-kind-root@paigasus.test';
const MISSING_EMAIL = 'nobody-sma928@paigasus.test';

// Journey 2 hands the organization id to journey 3 (the describe is serial).
let orgId = '';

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
    await expect(row).toContainText(/root/i);
  });

  test('Root looks up an email that has no user', async ({ page }) => {
    await loginAt(page, '/iam/orgs', ROOT_USER);
    const slug = `sma928-${Date.now().toString(36)}`;
    const form = page.getByRole('form', { name: 'Create organization' });
    await form.getByLabel('Slug').fill(slug);
    await form.getByLabel('Name').fill(`SMA-928 ${slug}`);
    await form.getByRole('button', { name: 'Create' }).click();
    await page
      .getByRole('region', { name: 'All organizations' })
      .getByRole('link', { name: `SMA-928 ${slug}` })
      .click();
    await page.waitForURL((url) => /^\/iam\/orgs\/[^/]+$/.test(url.pathname));
    orgId = new URL(page.url()).pathname.split('/').at(-1) ?? '';
    expect(orgId).not.toBe('');

    const add = page.getByRole('form', { name: 'Add member' });
    await add.getByLabel('User').fill(MISSING_EMAIL);
    await page.getByRole('option', { name: `Find ${MISSING_EMAIL}` }).click();
    await expect(add.getByText('No user has this email.')).toBeVisible();
  });

  test('the audit page shows the lookup', async ({ page }) => {
    expect(orgId, 'journey 2 must run first').not.toBe('');
    await loginAt(page, '/iam/audit', ROOT_USER);
    const rows = page.getByRole('row').filter({ hasText: 'LookupUserForMembership' }).filter({ hasText: orgId });
    await expect(rows.first()).toBeVisible();
  });
});
