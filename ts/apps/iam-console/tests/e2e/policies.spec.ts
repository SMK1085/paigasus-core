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
/** IAM accepts both ids (SMA-1119 review). Each link must have a name and open its policy. */
const BLANK_IDS = [
  { policyId: '', name: '(empty id)', title: '[empty id]' },
  { policyId: ' ', name: 'U+0020', title: '[U+0020]' },
  // The first strong character is right-to-left. The heading still reads left to right.
  { policyId: '\u05D0\u202Eabc', name: '\u05D0U+202Eabc', title: '\u05D0[U+202E]abc', shown: '\u05D0U+202Eabc' },
];
const BLANK_POLICIES = BLANK_IDS.map(({ policyId }) => ({ policyId, kind: 'static', source: `// id "${policyId}"\npermit(principal, action, resource);`, description: 'Blank id.', system: false }));
const ODD_POLICY = { policyId: ODD_ID, kind: 'static', source: '// a\u202Eb <script>x</script>\npermit(principal, action, resource);', description: 'Odd id.', system: false };

test('R33: Root opens a custom policy from the menu and reads its text (SMA-1119)', async ({ page, harness }) => {
  harness.useWorld({ overrides: { 'authz.listPolicies': () => ({ policies: [...WORLD_POLICIES, ODD_POLICY, ...BLANK_POLICIES] }) } });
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

  for (const { policyId, name, title, shown = policyId } of BLANK_IDS) {
    await page.goto(harness.url('/iam/policies'));
    await custom.getByRole('link', { name, exact: true }).click();
    await page.waitForURL((url) => url.pathname === '/iam/policies/detail' && url.searchParams.get('id') === policyId);
    await expect(page.locator('h1')).toHaveText(title);
    await expect(page.locator('h1')).toHaveCSS('direction', 'ltr');
    await expect(page.locator('h1')).toHaveCSS('unicode-bidi', 'isolate');
    await expect(page.getByRole('region', { name: 'Text of the policy' })).toContainText(`// id "${shown}"`);
  }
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
  // The degraded view makes no IAM call, so it shows no text of the URL.
  expect((await page.goto(harness.url('/iam/policies/detail?id=call-this-number')))?.status()).toBe(200);
  await expect(page.getByTestId('policy-degraded')).toBeVisible();
  await expect(page.locator('h1')).toHaveText('Policy');
  await expect(page.locator('main')).not.toContainText('call-this-number');
  expect(harness.iam.callsTo('authz.listPolicies').length).toBe(before);
});
