// SPDX-License-Identifier: Apache-2.0
//
// R21 (SMA-931 spec § 7.7): the organization overview links to the Members page, which shows names
// and roles, and "Add a member" attaches the member and then gives the chosen role.
import { signIn, waitForHydration } from './support/login';
import { ORG_ID, ORG_PRN } from './support/world';
import { expect, test } from './support/harness';

const NEW_PRINCIPAL_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e9';

test('R21: the org overview links to Members, which shows names and roles, and Add a member gives the chosen role (SMA-931)', async ({ page, harness }) => {
  await signIn(page, harness);
  await page.goto(harness.url(`/iam/orgs/${ORG_ID}`));
  await waitForHydration(page);

  // Step 1: the overview rows.
  const rows = page.getByRole('list', { name: 'Organization settings' });
  await expect(rows.getByRole('link', { name: /General/ })).toBeVisible();
  await expect(rows.getByRole('link', { name: /Members/ })).toContainText('1 member');
  await expect(rows.getByRole('link', { name: /Teams/ })).toContainText('1 team');

  // Step 2: the Members page shows the name, the email and the role.
  await rows.getByRole('link', { name: /Members/ }).click();
  await page.waitForURL((url) => url.pathname === `/iam/orgs/${ORG_ID}/members`);
  await waitForHydration(page);
  const row = page.getByRole('row').filter({ hasText: 'E2E User' });
  await expect(row).toHaveCount(1);
  await expect(row).toContainText('e2e-user@paigasus.test');
  await expect(row).toContainText('Org admin');

  // Step 3: Add a member, by PRN, with the Admin role.
  const attachesBefore = harness.iam.callsTo('tenancy.attachMembership').length;
  const grantsBefore = harness.iam.callsTo('authz.grantRole').length;
  const callsBefore = harness.iam.calls.length;
  await page.getByRole('button', { name: 'Add a member' }).click();
  const form = page.getByRole('form', { name: 'Add member' });
  // The user search opens its list at once, and the list covers this button, so send the click event itself.
  await form.getByRole('button', { name: 'Enter a PRN' }).dispatchEvent('click');
  await form.getByLabel('User').fill(NEW_PRINCIPAL_PRN);
  await form.getByLabel('Role').selectOption('admin');
  await form.getByRole('button', { name: 'Add member', exact: true }).click();

  // Step 4: one attach, then one grant, in this order.
  await expect.poll(() => harness.iam.callsTo('authz.grantRole').length).toBe(grantsBefore + 1);
  const attaches = harness.iam.callsTo('tenancy.attachMembership').slice(attachesBefore);
  const grants = harness.iam.callsTo('authz.grantRole').slice(grantsBefore);
  expect(attaches).toHaveLength(1);
  expect(grants).toHaveLength(1);
  expect(attaches[0]?.request).toMatchObject({ principalPrn: NEW_PRINCIPAL_PRN, nodePrn: ORG_PRN });
  expect(grants[0]?.request).toMatchObject({ roleKey: 'org_admin', scopePrn: ORG_PRN });
  const recent = harness.iam.calls.slice(callsBefore);
  const attachIndex = recent.findIndex((call) => call.method === 'tenancy.attachMembership');
  const grantIndex = recent.findIndex((call) => call.method === 'authz.grantRole');
  expect(attachIndex).toBeGreaterThanOrEqual(0);
  expect(attachIndex).toBeLessThan(grantIndex);
});
