// SPDX-License-Identifier: Apache-2.0
//
// The policies pages (SMA-1119). Root sees each custom and each system policy, and reads its text.
// A user who is not Root gets a real HTTP 403, and the pages need `iam.authz.cedar`.
import { denial } from '@paigasus/console-core/testing';
import { signIn } from './support/login';
import { ALL_ACTIONS, WORLD_POLICIES } from './support/world';
import { expect, test } from './support/harness';

/** An id with characters that a URL gives a meaning to, and a text that hides a part of a line. */
const ODD_ID = 'team/a?b=c&d 100%#ä';
const ODD_POLICY = { policyId: ODD_ID, kind: 'static', source: '// a\u202Eb <script>x</script>\npermit(principal, action, resource);', description: 'Odd id.', system: false };

test('R33: Root opens a custom policy from the menu and reads its text (SMA-1119)', async ({ page, harness }) => {
  harness.useWorld({ overrides: { 'authz.listPolicies': () => ({ policies: [...WORLD_POLICIES, ODD_POLICY] }) } });
  await signIn(page, harness);
  await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Policies', exact: true }).click();
  await page.waitForURL((url) => url.pathname === '/iam/policies');
  const custom = page.getByRole('region', { name: 'Custom policies' });
  await custom.getByRole('link', { name: 'disable-identity-link-writes' }).click();
  await page.waitForURL((url) => url.pathname === '/iam/policies/detail');
  await expect(page.locator('h1')).toHaveText('disable-identity-link-writes');
  await expect(page.getByRole('region', { name: 'Text of the policy' })).toContainText('forbid(');

  await page.goto(harness.url('/iam/policies'));
  await custom.getByRole('link', { name: ODD_ID }).click();
  await page.waitForURL((url) => url.pathname === '/iam/policies/detail' && url.searchParams.get('id') === ODD_ID);
  await expect(page.locator('h1')).toHaveText(ODD_ID);
  await expect(page.getByRole('region', { name: 'Text of the policy' })).toContainText('// aU+202Eb <script>x</script>');
});

test('R34: the policies pages answer 403 to a user who is not Root, and 404 for an unknown id or no capability (SMA-1119)', async ({ page, harness }) => {
  await signIn(page, harness);
  expect((await page.goto(harness.url('/iam/policies/detail?id=nobody')))?.status()).toBe(404);
  harness.useWorld({
    allow: ALL_ACTIONS.filter((action) => action !== 'ListPolicies'),
    overrides: {
      'authz.listPolicies': () => {
        throw denial();
      },
    },
  });
  for (const path of ['/iam/policies', '/iam/policies/detail?id=org_admin']) {
    expect((await page.goto(harness.url(path)))?.status()).toBe(403);
    await expect(page.getByTestId('forbidden-view')).toBeVisible();
  }
  await expect(page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Policies', exact: true })).toHaveCount(0);
  const before = harness.iam.callsTo('authz.listPolicies').length;
  harness.useWorld({ descriptor: { service: 'iam', version: '0.0.0-e2e', capabilities: ['iam.audit'] } });
  expect((await page.goto(harness.url('/iam/policies')))?.status()).toBe(404);
  harness.useWorld({ descriptor: { status: 503 } });
  expect((await page.goto(harness.url('/iam/policies')))?.status()).toBe(200);
  await expect(page.getByTestId('policies-degraded')).toBeVisible();
  expect(harness.iam.callsTo('authz.listPolicies').length).toBe(before);
});
