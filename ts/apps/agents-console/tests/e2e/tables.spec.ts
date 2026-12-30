// SPDX-License-Identifier: Apache-2.0
//
// The data tables of the zone in the browser (SMA-1136). A table renders on the server and hydrates in the
// browser. `pageerror` sees a hydration error, and `console` sees a `console.error` call.
import type { Page } from '@playwright/test';
import { expect, test } from './support/harness';
import { signIn } from './support/login';
import { AGENTS_PATH, EVENTS_TAB_PATH, INBOX_A_PATH, open } from './support/ops-page';

/** Records each console error and each uncaught error of the page, from this call on. */
function clientErrors(page: Page): string[] {
  const errors: string[] = [];
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(message.text());
  });
  page.on('pageerror', (error) => errors.push(error.message));
  return errors;
}

test('the two tables of the Agents page hydrate with no error, and Next gives the second page of agents', async ({ page, harness }) => {
  harness.useWorld();
  await signIn(page, harness, '/agents/overview');
  const errors = clientErrors(page);
  await open(page, harness, AGENTS_PATH);
  await expect(page.getByRole('table', { name: 'Agents', exact: true })).toBeVisible();
  await expect(page.getByRole('table', { name: 'External agents', exact: true })).toBeVisible();
  await page.getByRole('navigation', { name: 'Agents pages', exact: true }).getByRole('link', { name: 'Next' }).click();
  await expect(page.getByTestId('agent-table').locator('tbody tr')).toHaveCount(1);
  expect(errors).toEqual([]);
});

test('the events table and the runs table of the inbox page hydrate with no error', async ({ page, harness }) => {
  harness.useWorld();
  await signIn(page, harness, '/agents/overview');
  const errors = clientErrors(page);
  await open(page, harness, EVENTS_TAB_PATH);
  await expect(page.getByRole('table', { name: 'Events of the inbox' })).toBeVisible();
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await open(page, harness, `${INBOX_A_PATH}?tab=runs`);
  const runs = page.getByRole('table', { name: 'Runs of the inbox' });
  await runs.getByText('Show', { exact: true }).first().click();
  await expect(runs.getByTestId('run-private').first()).toBeVisible();
  expect(errors).toEqual([]);
});
