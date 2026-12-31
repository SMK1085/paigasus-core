// SPDX-License-Identifier: Apache-2.0
//
// The Usage page in a browser (SMA-1149): the menu entry, the GET form, the own view of a member and
// the capability gate. The Spend page and the tab "Usage" of a project (SMA-1150). The fake
// UsageService listens with TLS.
import { signIn } from './support/login';
import { expect, test } from './support/harness';
import { usageHandlers } from './support/usage-world';
import { ORG_ID, PROJECT_ID, PROJECT_NAME, PROJECT_PRN, TEAM_ID } from './support/world';

const USAGE_PATH = `/gateway/orgs/${ORG_ID}/usage`;

test('R47: an administrator opens Usage from the menu and changes the range (SMA-1149)', async ({ page, harness }) => {
  harness.useWorld({ usageCapability: true, usage: usageHandlers() });
  await signIn(page, harness, `/gateway/orgs/${ORG_ID}`);
  await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Usage', exact: true }).click();
  await page.waitForURL((url) => url.pathname === USAGE_PATH);
  await expect(page.locator('h1')).toHaveText('Usage');
  await expect(page.getByRole('region', { name: 'Requests' }).locator('svg').first()).toBeVisible();
  await page.getByLabel('Range').selectOption('24h');
  await page.getByRole('button', { name: 'Apply' }).click();
  await page.waitForURL((url) => url.pathname === USAGE_PATH && url.searchParams.get('range') === '24h');
  await page.getByRole('region', { name: 'Requests' }).getByText('Show data').click();
  await expect(page.getByRole('table', { name: 'Requests' }).getByRole('row')).toHaveCount(25);
  // The lists fail and the report does not: the page says so, and the team of the URL stays selected.
  harness.useWorld({ usageCapability: true, usage: usageHandlers({ facetsFail: true }) });
  await page.goto(harness.url(`${USAGE_PATH}?team=${TEAM_ID}`));
  await expect(page.getByRole('search', { name: 'Filter usage' }).getByRole('status')).toHaveText('The filter lists are not available. Try again in a moment.');
  await expect(page.getByLabel('Team')).toHaveValue(TEAM_ID);
  await expect(page.getByRole('region', { name: 'Requests' })).toBeVisible();
});

test('R48: a member sees only the own view, and 403 for a team (SMA-1149)', async ({ page, harness }) => {
  harness.useWorld({ usageCapability: true, usage: usageHandlers({ own: true }) });
  await signIn(page, harness, USAGE_PATH);
  await expect(page.getByText('You see your own calls. Calls of API keys are not included.')).toBeVisible();
  await expect(page.getByRole('region', { name: 'By API key' })).toHaveCount(0);
  const response = await page.goto(harness.url(`${USAGE_PATH}?team=${TEAM_ID}`));
  expect(response?.status()).toBe(403);
  await expect(page.getByTestId('forbidden-view')).toBeVisible();
  // A bad date runs no report, and the member still gets the bar of the own view.
  await page.goto(harness.url(`${USAGE_PATH}?range=custom&from=2026-03-02&to=2026-03-01`));
  await expect(page.getByText('You see your own calls. Calls of API keys are not included.')).toBeVisible();
  await expect(page.getByLabel('API key')).toHaveCount(0);
});

test('R49: with no capability there is no menu entry, and one render makes two usage calls with it (SMA-1149)', async ({ page, harness }) => {
  await signIn(page, harness, USAGE_PATH);
  await expect(page.getByTestId('usage-unavailable')).toHaveText('Usage is not available on this deployment.');
  await expect(page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Usage', exact: true })).toHaveCount(0);
  expect(harness.usage.calls).toEqual([]);
  harness.useWorld({ usageCapability: true, usage: usageHandlers() });
  await page.request.get(harness.url(USAGE_PATH));
  expect(harness.usage.calls.map((call) => call.method).sort()).toEqual(['GetUsageReport', 'ListUsageFacets']);
  expect(new Set(harness.usage.calls.map((call) => call.correlationId)).size).toBe(1);
});

test('R50: Spend shows a sum beside the requests with no price, and keeps the filter in the URL (SMA-1150)', async ({ page, harness }) => {
  const path = `/gateway/orgs/${ORG_ID}/spend`;
  harness.useWorld({ usageCapability: true, usage: usageHandlers() });
  await signIn(page, harness, `/gateway/orgs/${ORG_ID}`);
  await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Spend', exact: true }).click();
  await page.waitForURL((url) => url.pathname === path);
  await expect(page.locator('h1')).toHaveText('Spend');
  await expect(page.getByText('Calculated from the prices in Models. It is not an invoice.')).toBeVisible();
  await expect(page.getByText('42 requests have no price')).toBeVisible();
  await expect(page.getByRole('region', { name: 'Spend' }).locator('svg').first()).toBeVisible();
  await expect(page.getByRole('region', { name: 'By model' }).getByRole('cell', { name: 'No price', exact: true })).toBeVisible();
  await page.getByLabel('Calls').selectOption('system');
  await page.getByRole('button', { name: 'Apply' }).click();
  await page.waitForURL((url) => url.pathname === path && url.searchParams.get('calls') === 'system');
  await expect(page.getByText('The operator pays for these calls.')).toBeVisible();
  // No request of the choice has a price, so the chart shows no bar at $0.
  await expect(page.getByRole('region', { name: 'Spend' }).getByRole('heading', { name: 'No price' })).toBeVisible();
});

test('R51: a project administrator opens the Usage tab of the project (SMA-1150)', async ({ page, harness }) => {
  harness.useWorld({ usageCapability: true, projectAdmin: true, usage: usageHandlers({ onlyScope: PROJECT_PRN }) });
  await signIn(page, harness, `/gateway/orgs/${ORG_ID}/projects/${PROJECT_ID}`);
  await page.getByRole('navigation', { name: 'Sections' }).getByRole('link', { name: 'Usage', exact: true }).click();
  await page.waitForURL((url) => url.pathname === `/gateway/orgs/${ORG_ID}/projects/${PROJECT_ID}/usage`);
  await expect(page.locator('h1')).toHaveText(PROJECT_NAME);
  await expect(page.getByRole('region', { name: 'Usage by model' })).toBeVisible();
  await expect(page.getByRole('region', { name: 'Spend by model' })).toBeVisible();
  expect(harness.usage.calls.map((call) => call.request.scopePrn)).toEqual([PROJECT_PRN, PROJECT_PRN]);
  const response = await page.goto(harness.url(`/gateway/orgs/${ORG_ID}/usage`));
  expect(response?.status()).toBe(403);
});

test('R52: a store that does not answer keeps the page head and the filter (SMA-1150)', async ({ page, harness }) => {
  harness.useWorld({ usageCapability: true, usage: usageHandlers({ reportFail: true }) });
  await signIn(page, harness, `/gateway/orgs/${ORG_ID}/spend`);
  await expect(page.locator('h1')).toHaveText('Spend');
  await expect(page.getByRole('search', { name: 'Filter usage' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Usage is not available' })).toBeVisible();
});
