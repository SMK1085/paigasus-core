// SPDX-License-Identifier: Apache-2.0
//
// The Logs pages in a browser (SMA-1162, SMA-1163): the menu entry, 50 rows for each page, "Older",
// "Newest", the GET form, the record page, its 404 and the logs of a team. The fake UsageService listens
// with TLS.
import { signIn } from './support/login';
import { expect, test } from './support/harness';
import { usageHandlers } from './support/usage-world';
import { ORG_ID, TEAM_ID, TEAM_NAME } from './support/world';

const LOGS_PATH = `/gateway/orgs/${ORG_ID}/logs`;

test('R61: the logs page shows 50 requests, goes to older ones and back to the newest (SMA-1162)', async ({ page, harness }) => {
  const errors: string[] = [];
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(message.text());
  });
  page.on('pageerror', (error) => errors.push(error.message));

  harness.useWorld({ usageCapability: true, usage: usageHandlers() });
  await signIn(page, harness, `/gateway/orgs/${ORG_ID}`);
  await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Logs', exact: true }).click();
  await page.waitForURL((url) => url.pathname === LOGS_PATH);
  await expect(page.locator('h1')).toHaveText('Logs');

  const rows = page.getByTestId('log-row');
  const pager = page.getByRole('navigation', { name: 'Pages of requests' });
  await expect(rows).toHaveCount(50);
  await expect(rows.first()).toContainText('e2e-model-000');
  await expect(pager.getByRole('link', { name: 'Newest' })).toHaveCount(0);

  await pager.getByRole('link', { name: 'Older' }).click();
  await page.waitForURL((url) => url.pathname === LOGS_PATH && url.searchParams.get('pageToken') === '50');
  await expect(rows.first()).toContainText('e2e-model-050');
  await expect(rows).toHaveCount(50);
  await pager.getByRole('link', { name: 'Older' }).click();
  await page.waitForURL((url) => url.searchParams.get('pageToken') === '100');
  await expect(rows).toHaveCount(20);
  await expect(pager.getByRole('link', { name: 'Older' })).toHaveCount(0);

  await pager.getByRole('link', { name: 'Newest' }).click();
  await page.waitForURL((url) => url.pathname === LOGS_PATH && url.search === '');
  await expect(rows.first()).toContainText('e2e-model-000');

  await page.getByLabel('Result').selectOption('refused');
  await page.getByRole('button', { name: 'Apply' }).click();
  await page.waitForURL((url) => url.pathname === LOGS_PATH && url.searchParams.get('result') === 'refused');
  await expect(rows).toHaveCount(30);
  await expect(rows.first()).toContainText('Refused');
  expect(errors).toEqual([]);
});

test('R62: a person opens a request from the list and comes back (SMA-1163)', async ({ page, harness }) => {
  harness.useWorld({ usageCapability: true, usage: usageHandlers() });
  await signIn(page, harness, `/gateway/orgs/${ORG_ID}`);
  await page.goto(harness.url(`${LOGS_PATH}?result=refused`));
  const first = page.getByTestId('log-row').first();
  await expect(first).toContainText('e2e-model-003');

  await first.getByRole('rowheader').getByRole('link').click();
  await page.waitForURL((url) => url.pathname === `${LOGS_PATH}/0190a1e6-0000-7000-8000-000000000003` && url.search === '');
  await expect(page.locator('h1')).toHaveText('Request');
  const record = page.getByTestId('record-page');
  await expect(record).toContainText('$0.25');
  await expect(record.locator('time')).toHaveText(/^\d{1,2} [A-Z][a-z]{2} \d{4}, \d{2}:\d{2}:\d{2} UTC$/);
  await expect(record.getByText(/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/)).toBeVisible();

  await page.goBack();
  await page.waitForURL((url) => url.pathname === LOGS_PATH && url.searchParams.get('result') === 'refused');
  await expect(page.getByTestId('log-row').first()).toContainText('e2e-model-003');

  const unknown = await page.goto(harness.url(`${LOGS_PATH}/0190a1e6-0000-7000-8000-999999999999`));
  expect(unknown?.status()).toBe(404);
  await expect(page.locator('h1')).toHaveText('Request not found');

  await page.goto(harness.url(`/gateway/orgs/${ORG_ID}/teams/${TEAM_ID}/usage?range=30d`));
  await page.getByTestId('node-logs').click();
  const teamLogs = `/gateway/orgs/${ORG_ID}/teams/${TEAM_ID}/logs`;
  await page.waitForURL((url) => url.pathname === teamLogs && url.search === '?range=30d');
  await expect(page.locator('h1')).toHaveText(TEAM_NAME);
  await page.getByTestId('log-row').first().getByRole('rowheader').getByRole('link').click();
  await page.waitForURL((url) => url.pathname.startsWith(`${teamLogs}/`));
  await expect(page.getByTestId('record-page')).toContainText('Tokens and cost');
});
