// SPDX-License-Identifier: Apache-2.0
//
// The Logs page in a browser (SMA-1162): the menu entry, 50 rows for each page, "Older", "Newest" and
// the GET form. The fake UsageService listens with TLS.
import { signIn } from './support/login';
import { expect, test } from './support/harness';
import { usageHandlers } from './support/usage-world';
import { ORG_ID } from './support/world';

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
