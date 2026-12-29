// SPDX-License-Identifier: Apache-2.0
//
// R22 (SMA-917 spec § 6): an organization admin restricts the tools of a team, saves, reloads, and
// then gives the team every tool again. The IAM keeps the grant in the world's own state, so the
// reload reads what the save wrote.
import { signIn, waitForHydration } from './support/login';
import { ORG_ID, TEAM_ID, TEAM_NAME, TEAM_PRN } from './support/world';
import { expect, test } from './support/harness';

// The texts of the panel are written here. A spec must not import app-shell, because Playwright
// then loads React and Next.
const INHERITS_TEAM = 'This team has no grant. It can use every tool that the organization allows.';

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
  await expect(page.getByText('Tool grants limit API keys only. They do not limit people who sign in.')).toBeVisible();
  await expect(page.getByText('Tool policies are in log-only mode for this organization. The gateway logs a blocked tool call, but it does not stop it.')).toBeVisible();
  await expect(page.getByText(INHERITS_TEAM)).toBeVisible();

  // Step 2: restrict, uncheck web.search, and search without losing a checked tool.
  await page.getByRole('button', { name: 'Restrict tools' }).click();
  await page.getByRole('checkbox', { name: 'web.search' }).uncheck();
  await page.getByRole('searchbox', { name: 'Search', exact: true }).fill('list');
  await expect(page.getByRole('checkbox', { name: 'github.list_issues' })).toBeChecked();

  // Step 3: save. The message stays, because the panel is keyed by the subject.
  await page.getByRole('button', { name: 'Save tools' }).click();
  const result = page.getByTestId('tool-grant-result');
  await expect(result.getByText('Tools saved.')).toBeVisible();
  await page.getByRole('searchbox', { name: 'Search', exact: true }).fill('');
  await expect(page.getByRole('checkbox', { name: 'web.search' })).not.toBeChecked();
  await expect(page.getByText('Last saved by You, an organization admin, on 17 Dec 2026.')).toBeVisible();
  await expect(result.getByText('Tools saved.')).toBeVisible();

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
  await page.getByRole('button', { name: 'Inherit all' }).click();
  await expect(page.getByRole('alertdialog')).toContainText(TEAM_NAME);
  await page.getByRole('alertdialog').getByRole('button', { name: 'Remove grant' }).click();
  await expect(page.getByText(INHERITS_TEAM)).toBeVisible();
  await expect(page.getByTestId('tool-grant-result').getByText('The grant is removed. This item gets every tool that the level above allows.')).toBeVisible();

  // The delete named the team and the revision that the save returned (the world's first, 1n).
  const del = harness.iam.callsTo('toolPolicies.deleteToolGrant').at(-1)?.request;
  expect(del).toMatchObject({ expectedRevision: 1n, subject: { subject: { case: 'nodePrn', value: TEAM_PRN } } });

  // A reload reads the world: the grant is gone.
  await page.reload();
  await waitForHydration(page);
  await expect(page.getByText(INHERITS_TEAM)).toBeVisible();
});
