// SPDX-License-Identifier: Apache-2.0
//
// R23 (SMA-930 spec § 11): an admin invites an email that no user has, sees the invite in the "Invited"
// section with its expiry, and cancels it. The fake IAM keeps the invites per test, so the list changes with
// the calls. The fake's call log is shared by every test of the worker, so each test counts from `before`. A second test shows that an IAM without `iam.invitations` offers no invite.
import { signIn, waitForHydration } from './support/login';
import { INVITATIONS_DESCRIPTOR, ORG_ID, ORG_PRN } from './support/world';
import { expect, test } from './support/harness';

const EMAIL = 'new.person@example.com';

test('R23: Add a member offers an invite after a missing email, the Invited section lists it with its expiry, and Cancel removes it (SMA-930)', async ({ page, harness }) => {
  harness.useWorld({ descriptor: INVITATIONS_DESCRIPTOR });
  await signIn(page, harness);
  await page.goto(harness.url(`/iam/orgs/${ORG_ID}/members`));
  await waitForHydration(page);
  await expect(page.getByRole('heading', { name: 'Invited' })).toHaveCount(0);
  const before = {
    create: harness.iam.callsTo('invitations.createInvitation').length,
    attach: harness.iam.callsTo('tenancy.attachMembership').length,
    grant: harness.iam.callsTo('authz.grantRole').length,
  };

  // Step 1: look up an email that no user has, and invite it as a member.
  await page.getByRole('button', { name: 'Add a member' }).click();
  const form = page.getByRole('form', { name: 'Add member' });
  await form.getByLabel('User').fill(EMAIL);
  await page.getByRole('option', { name: `Find ${EMAIL}` }).click();
  await expect(form.getByText('No user has this email.')).toBeVisible();
  await expect(form.getByRole('radio', { name: `Invite ${EMAIL}` })).toBeChecked();
  await expect(form.getByText('The invite expires in 14 days.', { exact: false })).toBeVisible();
  await form.getByRole('button', { name: 'Invite', exact: true }).click();

  // Step 2: one invite call, with the email and the org member key, and no attach or grant.
  await expect(page.getByRole('heading', { name: 'Invited' })).toBeVisible();
  const invites = harness.iam.callsTo('invitations.createInvitation').slice(before.create);
  expect(invites).toHaveLength(1);
  expect(invites[0]?.request).toMatchObject({ nodePrn: ORG_PRN, email: EMAIL, roleKey: 'org_member' });
  expect(harness.iam.callsTo('tenancy.attachMembership')).toHaveLength(before.attach);
  expect(harness.iam.callsTo('authz.grantRole')).toHaveLength(before.grant);

  // Step 3: the dialog closed, and the section shows the row with its expiry.
  await expect(page.getByRole('dialog')).toHaveCount(0);
  const row = page.getByRole('row').filter({ hasText: EMAIL });
  await expect(row).toHaveCount(1);
  await expect(row).toContainText('Org member');
  await expect(row).toContainText(/Expires \d{1,2} \w{3} \d{4}/);

  // Step 4: cancel the invite after a confirmation, and the section goes away.
  const cancelsBefore = harness.iam.callsTo('invitations.cancelInvitation').length;
  await row.getByRole('button', { name: `Cancel invite for ${EMAIL}` }).click();
  const confirm = page.getByRole('dialog', { name: 'Cancel invite' });
  await confirm.getByRole('button', { name: 'Cancel invite', exact: true }).click();
  // An open dialog hides the page from a role query. Without this wait, the next check passes before the cancel call.
  await expect(confirm).toHaveCount(0);
  await expect(page.getByRole('heading', { name: 'Invited' })).toHaveCount(0);
  expect(harness.iam.callsTo('invitations.cancelInvitation').slice(cancelsBefore)).toHaveLength(1);
  await expect(page.getByRole('row').filter({ hasText: EMAIL })).toHaveCount(0);
});

test('R23b: an IAM without iam.invitations offers no invite after a missing email (SMA-930)', async ({ page, harness }) => {
  await signIn(page, harness);
  await page.goto(harness.url(`/iam/orgs/${ORG_ID}/members`));
  await waitForHydration(page);
  const before = { create: harness.iam.callsTo('invitations.createInvitation').length, list: harness.iam.callsTo('invitations.listInvitations').length };

  await page.getByRole('button', { name: 'Add a member' }).click();
  const form = page.getByRole('form', { name: 'Add member' });
  await form.getByLabel('User').fill(EMAIL);
  await page.getByRole('option', { name: `Find ${EMAIL}` }).click();

  await expect(form.getByText('No user has this email, or this organization, team or project no longer exists.')).toBeVisible();
  await expect(form.getByRole('radio')).toHaveCount(0);
  await expect(form.getByRole('button', { name: 'Add member', exact: true })).toBeDisabled();
  expect(harness.iam.callsTo('invitations.createInvitation')).toHaveLength(before.create);
  expect(harness.iam.callsTo('invitations.listInvitations')).toHaveLength(before.list);
});
