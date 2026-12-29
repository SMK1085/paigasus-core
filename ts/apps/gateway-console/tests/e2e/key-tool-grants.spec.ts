// SPDX-License-Identifier: Apache-2.0
//
// R31 (SMA-917): an organization admin restricts the tools of one API key, saves, reloads, and then
// gives the key every tool again. The fake IAM keeps the grant in the world's own state, so the
// reload reads what the save wrote.
import { signIn, waitForHydration } from './support/login';
import { ORG_ID, SEEDED_KEY_ID, SEEDED_KEY_PREFIX, SEEDED_SA_NAME } from './support/world';
import { expect, test } from './support/harness';

// The words of @paigasus/app-shell's TOOLS_COPY, written here: a spec must not import app-shell,
// because Playwright then loads React and Next. tests/unit/tool-grant-panel.test.tsx uses the
// constants themselves.
const COPY = {
  apiKeysOnly: 'Tool grants limit API keys only. They do not limit people who sign in.',
  noticeOff: 'Tool policies are off for this organization. The gateway does not apply tool grants.',
  inheritsKey: 'This key has no grant. Only the levels above it limit its tools.',
  restrict: 'Restrict tools',
  save: 'Save tools',
  saved: 'Tools saved.',
  setByYou: 'Last saved by You, an organization admin, on 17 Dec 2026.',
  inheritAll: 'Inherit all',
  inheritConfirmLabel: 'Remove grant',
  inherited: 'The grant is removed. This item gets every tool that the level above allows.',
} as const;

const KEYS_PATH = `/gateway/orgs/${ORG_ID}/keys`;

function sortedNames(request: unknown): string[] {
  const names = (request as { names?: string[] } | undefined)?.names;
  return [...(names ?? ['(no request)'])].sort();
}

test('R31: restrict the tools of an API key, then inherit all (SMA-917)', async ({ page, harness }) => {
  harness.useWorld({ seedServiceAccount: true, seedApiKey: true });
  await signIn(page, harness, KEYS_PATH);

  // Step 1: select the account, then open the Tools panel of its key.
  await page
    .getByTestId('service-accounts')
    .getByRole('link', { name: `Select ${SEEDED_SA_NAME}`, exact: true })
    .click();
  await page.waitForURL((url) => url.searchParams.has('sa'));
  await waitForHydration(page);
  await page.getByRole('link', { name: `Tools of key ${SEEDED_KEY_PREFIX}`, exact: true }).click();
  await page.waitForURL((url) => url.searchParams.get('tools') === SEEDED_KEY_ID);
  await waitForHydration(page);
  await expect(page.getByText(COPY.apiKeysOnly, { exact: true })).toBeVisible();
  await expect(page.getByText(COPY.noticeOff, { exact: true })).toBeVisible();
  await expect(page.getByText(COPY.inheritsKey, { exact: true })).toBeVisible();

  // Step 2: restrict, and uncheck web.search.
  await page.getByRole('button', { name: COPY.restrict, exact: true }).click();
  await page.getByRole('checkbox', { name: 'web.search', exact: true }).uncheck();

  // Step 3: save. The message stays, because the panel is keyed by the subject.
  await page.getByRole('button', { name: COPY.save, exact: true }).click();
  const result = page.getByTestId('tool-grant-result');
  await expect(result.getByText(COPY.saved, { exact: true })).toBeVisible();
  // Only the refreshed server data shows this line, so the checks below run on the refreshed page.
  const setBy = page.getByText(COPY.setByYou, { exact: true });
  await expect(setBy).toBeVisible();
  await expect(page.getByRole('checkbox', { name: 'web.search', exact: true })).not.toBeChecked();
  await expect(result.getByText(COPY.saved, { exact: true })).toBeVisible();

  // The save sent the two kept names, against revision 0, for the key.
  const put = harness.iam.callsTo('toolPolicies.putToolGrant').at(-1)?.request;
  expect(put).toMatchObject({ expectedRevision: 0n, subject: { subject: { case: 'apiKeyId', value: SEEDED_KEY_ID } } });
  expect(sortedNames(put)).toEqual(['github.create_issue', 'github.list_issues']);

  // Step 4: a reload reads the saved grant.
  await page.reload();
  await waitForHydration(page);
  await expect(page.getByRole('checkbox', { name: 'web.search', exact: true })).not.toBeChecked();
  await expect(page.getByRole('checkbox', { name: 'github.create_issue', exact: true })).toBeChecked();

  // Step 5: inherit all, then confirm.
  await page.getByRole('button', { name: COPY.inheritAll, exact: true }).click();
  await page.getByRole('alertdialog').getByRole('button', { name: COPY.inheritConfirmLabel, exact: true }).click();
  await expect(page.getByText(COPY.inheritsKey, { exact: true })).toBeVisible();
  await expect(page.getByTestId('tool-grant-result').getByText(COPY.inherited, { exact: true })).toBeVisible();
  await expect(setBy).toHaveCount(0);

  // The delete named the key and the revision that the save returned (the world's first, 1n).
  const del = harness.iam.callsTo('toolPolicies.deleteToolGrant').at(-1)?.request;
  expect(del).toMatchObject({ expectedRevision: 1n, subject: { subject: { case: 'apiKeyId', value: SEEDED_KEY_ID } } });

  // A reload reads the world: the grant is gone.
  await page.reload();
  await waitForHydration(page);
  await expect(page.getByText(COPY.inheritsKey, { exact: true })).toBeVisible();
});
