// SPDX-License-Identifier: Apache-2.0
//
// A name and a model id of 120 characters with no space must wrap in a table cell. The real browser is
// the only control: `overflow-wrap: break-word` does not lower the min-content width of a cell in an
// auto-layout table, so the table grows wider than its box and scrolls sideways, and a class-string
// test cannot see that. The page width is the Desktop Chrome width (1280 px).
import type { Locator } from '@playwright/test';
import { signIn } from './support/login';
import { expect, test } from './support/harness';
import { agentId, LONG_NAME, LONG_TEXT_AGENT_INDEX, ORG_ID } from './support/world';

/** The `Table` of @paigasus/ui wraps the table in a box with `overflow-x: auto`. That box is the parent. */
async function expectNoSidewaysScroll(table: Locator): Promise<void> {
  const sizes = await table.locator('xpath=..').evaluate((box) => ({ scrollWidth: box.scrollWidth, clientWidth: box.clientWidth }));
  expect(sizes.clientWidth).toBeGreaterThan(0);
  expect(sizes.scrollWidth).toBeLessThanOrEqual(sizes.clientWidth);
}

test('a long agent name and model id wrap in the agent table and do not scroll the table sideways', async ({ page, harness }) => {
  await signIn(page, harness, '/agents/overview');
  harness.useWorld({ longText: true });

  await page.goto(harness.url(`/agents/orgs/${ORG_ID}`));
  const table = page.getByTestId('agent-table');
  await expect(table.getByRole('link', { name: LONG_NAME })).toBeVisible();

  await expectNoSidewaysScroll(table);
});

test('a long name, model id and instructions wrap on the agent page and do not scroll the page sideways', async ({ page, harness }) => {
  await signIn(page, harness, '/agents/overview');
  harness.useWorld({ longText: true, instructions: `instructions-${'i'.repeat(300)}` });

  await page.goto(harness.url(`/agents/orgs/${ORG_ID}/agents/${agentId(LONG_TEXT_AGENT_INDEX)}`));
  await expect(page.getByRole('heading', { level: 1, name: LONG_NAME })).toBeVisible();
  await expect(page.getByTestId('inbox-table')).toBeVisible();

  await expectNoSidewaysScroll(page.getByTestId('inbox-table'));
  const page_ = await page.evaluate(() => ({ scrollWidth: document.documentElement.scrollWidth, clientWidth: document.documentElement.clientWidth }));
  expect(page_.scrollWidth).toBeLessThanOrEqual(page_.clientWidth);
});
