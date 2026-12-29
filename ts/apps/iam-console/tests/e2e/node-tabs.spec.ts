// SPDX-License-Identifier: Apache-2.0
//
// The tabs of a node, the create dialog and the status codes of a sub-page (SMA-1097, row R24).
//
// R24 scripts STATEFUL team handlers: CreateTeam adds to the list that ListTeams answers. The new team
// is then on the screen only when the page read the list again after the action.
import { randomUUID } from 'node:crypto';
import { denial } from '@paigasus/console-core/testing';
import { NodeStatus } from '@paigasus/sdk/iam/types';
import { signIn, waitForHydration } from './support/login';
import { ORG_ID, ORG_NAME, ORG_PRN, TEAM_NAME, TEAM_PRN } from './support/world';
import { expect, test } from './support/harness';

const ORG_PATH = `/iam/orgs/${ORG_ID}`;
const NEW_TEAM_NAME = 'Data Team';

test('R24: the tabs of an organization, a team made in the dialog, and the status codes of a sub-page (SMA-1097)', async ({ page, harness }) => {
  await signIn(page, harness);
  const active = { status: NodeStatus.ACTIVE, effectiveStatus: NodeStatus.ACTIVE };
  const teams = [{ prn: TEAM_PRN, orgPrn: ORG_PRN, slug: 'platform', name: TEAM_NAME, ...active }];
  harness.useWorld({
    overrides: {
      'tenancy.listTeams': () => ({ teams: [...teams] }),
      'tenancy.createTeam': (req: { orgPrn: string; slug: string; name: string }) => {
        const team = { prn: `prn:pgs:iam::${ORG_ID}:team/${randomUUID()}`, orgPrn: req.orgPrn, slug: req.slug, name: req.name, ...active };
        teams.push(team);
        return { team };
      },
    },
  });
  const createsBefore = harness.iam.callsTo('tenancy.createTeam').length;

  // Step 1: the Teams tab.
  await page.goto(harness.url(ORG_PATH));
  await waitForHydration(page);
  const tabs = page.getByRole('navigation', { name: 'Organization sections' });
  await tabs.getByRole('link', { name: 'Teams', exact: true }).click();
  await page.waitForURL((url) => url.pathname === `${ORG_PATH}/teams`);
  await expect(tabs.getByRole('link', { name: 'Teams', exact: true })).toHaveAttribute('aria-current', 'page');

  // Step 2: create a team in the dialog. The mark on the document is lost on a document load.
  await page.evaluate(() => {
    document.documentElement.dataset.r24 = 'same-document';
  });
  await page.getByRole('button', { name: 'Create team' }).click();
  const form = page.getByRole('dialog').getByRole('form', { name: 'Create team' });
  await form.getByLabel('Slug').fill('data');
  await form.getByLabel('Name').fill(NEW_TEAM_NAME);
  await form.getByRole('button', { name: 'Create' }).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(page.getByRole('region', { name: 'Teams', exact: true }).getByRole('link', { name: NEW_TEAM_NAME })).toBeVisible();
  await expect(page.locator('html')).toHaveAttribute('data-r24', 'same-document');
  const creates = harness.iam.callsTo('tenancy.createTeam').slice(createsBefore);
  expect(creates).toHaveLength(1);
  expect(creates[0]?.request).toMatchObject({ orgPrn: ORG_PRN, slug: 'data', name: NEW_TEAM_NAME });

  // Step 3: the Settings tab keeps the route /general.
  await tabs.getByRole('link', { name: 'Settings', exact: true }).click();
  await page.waitForURL((url) => url.pathname === `${ORG_PATH}/general`);
  await expect(page.getByRole('heading', { level: 2, name: 'Settings', exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { level: 1 })).toHaveCount(1);
  await expect(page.getByRole('heading', { level: 1 })).toHaveText(ORG_NAME);

  // Step 4: a sub-page of a URL that names no organization is a real 404.
  const missing = await page.goto(harness.url('/iam/orgs/not-a-uuid/teams'));
  expect(missing?.status()).toBe(404);

  // Step 5: a denied organization is a real 403 on each sub-page.
  harness.useWorld({
    overrides: {
      'tenancy.getOrganization': () => {
        throw denial();
      },
    },
  });
  for (const sub of ['members', 'teams']) {
    const denied = await page.goto(harness.url(`${ORG_PATH}/${sub}`));
    expect(denied?.status()).toBe(403);
    await expect(page.getByTestId('forbidden-view')).toBeVisible();
  }
});
