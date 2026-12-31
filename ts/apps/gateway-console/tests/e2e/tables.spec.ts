// SPDX-License-Identifier: Apache-2.0
//
// The data tables of the zone in the browser (SMA-1138). A table renders on the server and hydrates in the
// browser. `pageerror` sees a hydration error, and `console` sees a `console.error` call.
import type { Page } from '@playwright/test';
import { expect, test } from './support/harness';
import { signIn, waitForHydration } from './support/login';
import { ORG_ID, SEEDED_SA_ID, TEAM_ID } from './support/world';

/** Records each console error and each uncaught error of the page, from this call on. */
function clientErrors(page: Page): string[] {
  const errors: string[] = [];
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(message.text());
  });
  page.on('pageerror', (error) => errors.push(error.message));
  return errors;
}

/** Each page, with the name, the row test id and the group label of each table. A server table has no group label. */
const PAGES = [
  { path: `/gateway/orgs/${ORG_ID}`, tables: [['Model access for people', 'people-holder-row', 'Group people by']] },
  {
    path: `/gateway/orgs/${ORG_ID}/models`,
    tables: [
      ['Vendor keys', 'model-key-row', 'Group keys by'],
      ['Models', 'model-row', 'Group models by'],
      ['Available models', 'available-row', 'Group available models by'],
    ],
  },
  { path: `/gateway/orgs/${ORG_ID}/teams/${TEAM_ID}/models`, tables: [['Granted models', 'granted-row', 'Group granted models by']] },
  {
    path: `/gateway/orgs/${ORG_ID}/keys?sa=${SEEDED_SA_ID}`,
    tables: [
      ['Service accounts', 'sa-row', null],
      ['API keys', 'api-key-row', null],
    ],
  },
] as const;

test('R46: each data table of the console hydrates with no error (SMA-1138)', async ({ page, harness }) => {
  harness.useWorld({ seedTableRows: true, seedServiceAccount: true, seedApiKey: true });
  await signIn(page, harness);
  const errors = clientErrors(page);

  for (const { path, tables } of PAGES) {
    const response = await page.goto(harness.url(path));
    expect(response?.status(), path).toBe(200);
    await waitForHydration(page);
    for (const [name, testId, groupLabel] of tables) {
      const where = `${path}: ${name}`;
      const table = page.getByRole('table', { name, exact: true });
      await expect(table, where).toBeVisible();
      await expect(table.getByTestId(testId), where).toHaveCount(groupLabel === null ? 1 : 2);
      if (groupLabel !== null) await expect(page.getByLabel(groupLabel, { exact: true }), where).toBeVisible();
    }
  }
  expect(errors).toEqual([]);
});
