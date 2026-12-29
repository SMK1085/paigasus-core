// SPDX-License-Identifier: Apache-2.0
//
// R21 (SMA-931 spec § 7.7): the organization overview links to the Members page, which shows names
// and roles, "Add a member" attaches the member and then gives the chosen role, and "Edit roles"
// saves the difference of the roles (SMA-1001).
import { denial, type FakeIamHandlers } from '@paigasus/console-core/testing';
import { PrincipalKind } from '@paigasus/sdk/iam/types';
import { signIn, waitForHydration } from './support/login';
import { ORG_ID, ORG_PRN, PRINCIPAL_PRN, worldHandlers } from './support/world';
import { expect, test } from './support/harness';

const NEW_PRINCIPAL_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e9';

/** The role grants of the signed-in user on the organization, kept between calls. `failNextRevoke` makes one revoke fail. */
function statefulGrants(faults: { failNextRevoke: boolean; failRevokeOf: string }): FakeIamHandlers {
  // The second principal keeps a choice "MCP user" in the role filter after the first one loses it.
  let grants = [
    { id: 'grant-admin', principalPrn: PRINCIPAL_PRN, roleKey: 'org_admin', scopePrn: ORG_PRN },
    { id: 'grant-other', principalPrn: NEW_PRINCIPAL_PRN, roleKey: 'mcp_user', scopePrn: ORG_PRN },
  ];
  return {
    'authz.listRoleGrants': (req) => ({
      // The e2e principal is a user: a service-account read finds none of its grants.
      grants: grants.filter(
        (grant) =>
          req.principalKind !== PrincipalKind.SERVICE_ACCOUNT &&
          ((req.principalPrn ?? '') === '' || grant.principalPrn === req.principalPrn) &&
          ((req.scopePrn ?? '') === '' || grant.scopePrn === req.scopePrn) &&
          ((req.roleKey ?? '') === '' || grant.roleKey === req.roleKey),
      ),
    }),
    'authz.grantRole': (req) => {
      const grant = { id: `grant-${String(req.roleKey)}`, principalPrn: String(req.principalPrn), roleKey: String(req.roleKey), scopePrn: String(req.scopePrn) };
      grants = [...grants, grant];
      return { grant };
    },
    'authz.revokeRole': (req) => {
      if (faults.failNextRevoke || req.id === faults.failRevokeOf) {
        faults.failNextRevoke = false;
        throw denial();
      }
      grants = grants.filter((grant) => grant.id !== req.id);
      return {};
    },
  };
}

test('R21: the org overview links to Members, which shows names and roles, and Add a member gives the chosen role (SMA-931)', async ({ page, harness }) => {
  await signIn(page, harness);
  await page.goto(harness.url(`/iam/orgs/${ORG_ID}`));
  await waitForHydration(page);

  // Step 1: the tabs and the stat cards.
  const tabs = page.getByRole('navigation', { name: 'Organization sections' });
  await expect(tabs.getByRole('link')).toHaveText(['Overview', 'Members', 'Teams', 'Settings']);
  await expect(page.getByTestId('stat-members')).toHaveText('Members 1');
  await expect(page.getByTestId('stat-teams')).toHaveText('Teams 1');

  // Step 2: the Members page shows the name, the email and the role.
  await tabs.getByRole('link', { name: 'Members', exact: true }).click();
  await page.waitForURL((url) => url.pathname === `/iam/orgs/${ORG_ID}/members`);
  await waitForHydration(page);
  const row = page.getByRole('row').filter({ hasText: 'E2E User' });
  await expect(row).toHaveCount(1);
  await expect(row).toContainText('e2e-user@paigasus.test');
  await expect(row.locator('[data-slot="badge"]').filter({ hasText: 'Org admin' })).toHaveCount(1);

  // Step 3: Add a member, by PRN, with the Admin role.
  const attachesBefore = harness.iam.callsTo('tenancy.attachMembership').length;
  const grantsBefore = harness.iam.callsTo('authz.grantRole').length;
  const callsBefore = harness.iam.calls.length;
  await page.getByRole('button', { name: 'Add a member' }).click();
  const form = page.getByRole('form', { name: 'Add member' });
  await form.getByRole('button', { name: 'Enter a PRN' }).click();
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

  // Step 5: Edit roles gives one role (SMA-1001). The handlers keep the grants, so the page shows the change.
  const faults = { failNextRevoke: false, failRevokeOf: '' };
  harness.iam.setHandlers(worldHandlers({ overrides: statefulGrants(faults) }));
  await page.reload();
  await waitForHydration(page);
  const grantsBeforeEdit = harness.iam.callsTo('authz.grantRole').length;
  const revokesBeforeEdit = harness.iam.callsTo('authz.revokeRole').length;
  const editRoles = async (): Promise<void> => {
    await row.getByRole('button', { name: 'Actions for E2E User' }).click();
    await page.getByRole('menuitem', { name: 'Edit roles' }).click();
    await page.getByRole('searchbox', { name: 'Search roles' }).fill('agent');
  };
  const dialog = page.getByRole('dialog', { name: 'Edit roles' });
  await editRoles();
  await dialog.getByRole('checkbox', { name: 'Agent admin' }).check();
  await dialog.getByRole('button', { name: 'Save roles' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(row.locator('[data-slot="badge"]').filter({ hasText: 'Agent admin' })).toHaveCount(1);
  await expect(row.getByRole('button', { name: 'Actions for E2E User' })).toBeFocused();
  const added = harness.iam.callsTo('authz.grantRole').slice(grantsBeforeEdit);
  expect(added).toHaveLength(1);
  expect(added[0]?.request).toMatchObject({ roleKey: 'agent_admin', scopePrn: ORG_PRN });
  expect(harness.iam.callsTo('authz.revokeRole')).toHaveLength(revokesBeforeEdit);

  // Step 6: and takes it back.
  await editRoles();
  await dialog.getByRole('checkbox', { name: 'Agent admin' }).uncheck();
  await dialog.getByRole('button', { name: 'Save roles' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(row.locator('[data-slot="badge"]').filter({ hasText: 'Agent admin' })).toHaveCount(0);
  expect(harness.iam.callsTo('authz.revokeRole').slice(revokesBeforeEdit)).toHaveLength(1);
  expect(harness.iam.callsTo('authz.grantRole')).toHaveLength(grantsBeforeEdit + 1);

  // Step 7: a save that stops after one write starts again from the roles that the page shows now.
  const openDialog = async (): Promise<void> => {
    await row.getByRole('button', { name: 'Actions for E2E User' }).click();
    await page.getByRole('menuitem', { name: 'Edit roles' }).click();
  };
  const role = (name: string) => dialog.getByRole('checkbox', { name });
  await openDialog();
  await role('MCP user').check();
  await dialog.getByRole('button', { name: 'Save roles' }).click();
  await expect(dialog).toHaveCount(0);
  await openDialog();
  await role('MCP user').uncheck();
  await role('Gateway user').check();
  faults.failNextRevoke = true;
  await dialog.getByRole('button', { name: 'Save roles' }).click();
  await expect(dialog.getByTestId('form-error')).toContainText('Some roles were changed.');
  await expect(role('Gateway user')).toBeChecked();
  await expect(role('MCP user')).toBeChecked();
  const revokesBeforeReverse = harness.iam.callsTo('authz.revokeRole').length;
  await role('Gateway user').uncheck();
  await dialog.getByRole('button', { name: 'Save roles' }).click();
  await expect(dialog).toHaveCount(0);
  const reversed = harness.iam.callsTo('authz.revokeRole').slice(revokesBeforeReverse);
  expect(reversed).toHaveLength(1);
  expect(reversed[0]?.request).toMatchObject({ id: 'grant-gateway_user' });

  // Step 8: the save removes its own row from a filtered list. The error stays above the list.
  await openDialog();
  await role('Gateway user').check();
  await dialog.getByRole('button', { name: 'Save roles' }).click();
  await expect(dialog).toHaveCount(0);
  await page.goto(harness.url(`/iam/orgs/${ORG_ID}/members?role=mcp_user`));
  await waitForHydration(page);
  await openDialog();
  await role('MCP user').uncheck();
  await role('Gateway user').uncheck();
  faults.failRevokeOf = 'grant-gateway_user';
  await dialog.getByRole('button', { name: 'Save roles' }).click();
  await expect(row).toHaveCount(0);
  await expect(dialog).toHaveCount(0);
  const failure = page.getByTestId('form-error');
  await expect(failure).toHaveCount(1);
  await expect(failure).toContainText('The save of the roles of E2E User failed. Some roles were changed.');
});
