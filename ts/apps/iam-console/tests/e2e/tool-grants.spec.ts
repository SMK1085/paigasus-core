// SPDX-License-Identifier: Apache-2.0
//
// R22 (SMA-917 spec § 6): an organization admin restricts the tools of a team, saves, reloads, and
// then gives the team every tool again. The IAM keeps the grant in the world's own state, so the
// reload reads what the save wrote.
import { signIn, waitForHydration } from './support/login';
import { ORG_ID, TEAM_ID, TEAM_PRN } from './support/world';
import { TOOLS_COPY } from '../../app/(console)/orgs/_tools/copy';
import { expect, test } from './support/harness';

function sortedNames(request: unknown): string[] {
  const names = (request as { names?: string[] } | undefined)?.names;
  return [...(names ?? ['(no request)'])].sort();
}

test('R22: restrict the tools of a team, then inherit all (SMA-917)', async ({ page, harness }) => {
  await signIn(page, harness);
  await page.goto(harness.url(`/iam/orgs/${ORG_ID}/teams/${TEAM_ID}`));
  await waitForHydration(page);

  // Step 1: the Tools tab of the team overview.
  await page.getByRole('navigation', { name: 'Team sections' }).getByRole('link', { name: 'Tools', exact: true }).click();
  await page.waitForURL((url) => url.pathname === `/iam/orgs/${ORG_ID}/teams/${TEAM_ID}/tools`);
  await waitForHydration(page);
  await expect(page.getByText(TOOLS_COPY.apiKeysOnly)).toBeVisible();
  await expect(page.getByText(TOOLS_COPY.notice['log-only'])).toBeVisible();
  await expect(page.getByText(TOOLS_COPY.inherits('team'))).toBeVisible();

  // Step 2: restrict, uncheck web.search, and search without losing a checked tool.
  await page.getByRole('button', { name: TOOLS_COPY.restrict }).click();
  await page.getByRole('checkbox', { name: 'web.search' }).uncheck();
  await page.getByRole('searchbox', { name: 'Search', exact: true }).fill('list');
  await expect(page.getByRole('checkbox', { name: 'github.list_issues' })).toBeChecked();

  // Step 3: save. The message stays, because the panel is keyed by the subject.
  await page.getByRole('button', { name: TOOLS_COPY.save }).click();
  const result = page.getByTestId('tool-grant-result');
  await expect(result.getByText(TOOLS_COPY.saved)).toBeVisible();
  await page.getByRole('searchbox', { name: 'Search', exact: true }).fill('');
  await expect(page.getByRole('checkbox', { name: 'web.search' })).not.toBeChecked();
  await expect(page.getByText(TOOLS_COPY.setBy('You', 'organization', '2026-12-17'))).toBeVisible();
  await expect(result.getByText(TOOLS_COPY.saved)).toBeVisible();

  // The save sent the two kept names, against revision 0, for the team.
  const put = harness.iam.callsTo('toolPolicies.putToolGrant').at(-1)?.request;
  expect(put).toMatchObject({ expectedRevision: 0n, subject: { subject: { case: 'nodePrn', value: TEAM_PRN } } });
  expect(sortedNames(put)).toEqual(['github.create_issue', 'github.list_issues']);

  // Step 4: a reload reads the saved grant.
  await page.reload();
  await waitForHydration(page);
  await expect(page.getByRole('checkbox', { name: 'web.search' })).not.toBeChecked();
  await expect(page.getByRole('checkbox', { name: 'github.create_issue' })).toBeChecked();

  // Step 5: inherit all, then confirm.
  await page.getByRole('button', { name: TOOLS_COPY.inheritAll }).click();
  await page.getByRole('button', { name: TOOLS_COPY.confirm }).click();
  await expect(page.getByText(TOOLS_COPY.inherits('team'))).toBeVisible();
  await expect(page.getByTestId('tool-grant-result').getByText(TOOLS_COPY.inherited)).toBeVisible();

  // The delete named the team and the revision that the save returned (the world's first, 1n).
  const del = harness.iam.callsTo('toolPolicies.deleteToolGrant').at(-1)?.request;
  expect(del).toMatchObject({ expectedRevision: 1n, subject: { subject: { case: 'nodePrn', value: TEAM_PRN } } });

  // A reload reads the world: the grant is gone.
  await page.reload();
  await waitForHydration(page);
  await expect(page.getByText(TOOLS_COPY.inherits('team'))).toBeVisible();
});
