// SPDX-License-Identifier: Apache-2.0
//
// The user page (SMA-1118). Root sees the four sections of one person. A user who is not Root gets a
// real HTTP 403, and an id that is no user gets a 404.
import { denial } from '@paigasus/console-core/testing';
import { signIn } from './support/login';
import { PRINCIPAL_PRN } from './support/world';
import { expect, test } from './support/harness';

const PRINCIPAL_ID = PRINCIPAL_PRN.slice(PRINCIPAL_PRN.lastIndexOf('/') + 1);

test('R30: Root opens a user and sees the four sections (SMA-1118)', async ({ page, harness }) => {
  await signIn(page, harness);
  const response = await page.goto(harness.url(`/iam/users/${PRINCIPAL_ID}`));
  expect(response?.status()).toBe(200);
  await expect(page.locator('h1')).toHaveText('E2E User');
  for (const name of ['Profile', 'External identities', 'Roles', 'Memberships']) await expect(page.getByRole('region', { name })).toBeVisible();
  await expect(page.getByRole('region', { name: 'External identities' })).toContainText('https://idp.paigasus.test');
  await expect(page.getByRole('region', { name: 'Roles' })).toContainText('Org admin');
});

test('R31: a user who is not Root gets a 403, and an unknown user is a 404 (SMA-1118)', async ({ page, harness }) => {
  await signIn(page, harness);
  for (const path of ['/iam/users/not-a-uuid', '/iam/users/0190a1e5-0000-7000-8000-00000000dead']) {
    expect((await page.goto(harness.url(path)))?.status()).toBe(404);
  }
  harness.useWorld({
    overrides: {
      'users.batchGetUsers': () => {
        throw denial();
      },
    },
  });
  expect((await page.goto(harness.url(`/iam/users/${PRINCIPAL_ID}`)))?.status()).toBe(403);
  await expect(page.getByTestId('forbidden-view')).toBeVisible();
});
