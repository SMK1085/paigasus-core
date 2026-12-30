// SPDX-License-Identifier: Apache-2.0
//
// The roles pages (SMA-1117). Root sees each system role and its actions. A user who is not Root gets
// a real HTTP 403, and the pages need `iam.authz.cedar`.
import { denial } from '@paigasus/console-core/testing';
import { signIn } from './support/login';
import { ALL_ACTIONS } from './support/world';
import { expect, test } from './support/harness';

test('R27: Root opens a role from the menu and sees its actions (SMA-1117)', async ({ page, harness }) => {
  await signIn(page, harness);
  await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Roles', exact: true }).click();
  await page.waitForURL((url) => url.pathname === '/iam/roles');
  await page.getByRole('link', { name: 'Org admin' }).click();
  await page.waitForURL((url) => url.pathname === '/iam/roles/org_admin');
  await expect(page.locator('h1')).toHaveText('Org admin');
  await expect(page.getByRole('region', { name: 'Actions (2)' }).getByRole('listitem')).toHaveCount(2);
  expect((await page.goto(harness.url('/iam/roles/nobody')))?.status()).toBe(404);
});

test('R28: a user who is not Root has no Roles entry and gets a 403 on each roles page (SMA-1117)', async ({ page, harness }) => {
  harness.useWorld({
    allow: ALL_ACTIONS.filter((action) => action !== 'ListPolicies'),
    overrides: {
      'authz.listPolicies': () => {
        throw denial();
      },
    },
  });
  await signIn(page, harness);
  await expect(page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Roles', exact: true })).toHaveCount(0);
  for (const path of ['/iam/roles', '/iam/roles/org_admin']) {
    const response = await page.goto(harness.url(path));
    expect(response?.status()).toBe(403);
    await expect(page.getByTestId('forbidden-view')).toBeVisible();
  }
});

test('R29: the roles pages need iam.authz.cedar: 404 without it, the degraded view with a degraded IAM (SMA-1117)', async ({ page, harness }) => {
  await signIn(page, harness);
  const before = harness.iam.callsTo('authz.listPolicies').length;
  harness.useWorld({ descriptor: { service: 'iam', version: '0.0.0-e2e', capabilities: ['iam.audit'] } });
  expect((await page.goto(harness.url('/iam/roles')))?.status()).toBe(404);
  harness.useWorld({ descriptor: { status: 503 } });
  expect((await page.goto(harness.url('/iam/roles')))?.status()).toBe(200);
  await expect(page.getByTestId('roles-degraded')).toBeVisible();
  expect(harness.iam.callsTo('authz.listPolicies').length).toBe(before);
});
