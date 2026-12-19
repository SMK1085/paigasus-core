// SPDX-License-Identifier: Apache-2.0
//
// A name and a model id of 120 characters with no space must wrap in a table cell. The real browser is
// the only control: `overflow-wrap: break-word` does not lower the min-content width of a cell in an
// auto-layout table, so the table grows wider than its box and scrolls sideways, and a class-string
// test cannot see that. The page width is the Desktop Chrome width (1280 px).
import type { Locator } from '@playwright/test';
import { signIn } from './support/login';
import { expect, test } from './support/harness';
import { APPROVALS_TAB_PATH, EVENT_PATH, EVENTS_TAB_PATH, ORG_APPROVALS_PATH, open } from './support/ops-page';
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

// The operator pages at a narrow viewport (a phone). Long names with no space sit in the attention table,
// the event table with its Replay button, the run list, the approvals and the event page. The PAGE must not
// scroll sideways. A table of seven columns is wider than 360 px by design and scrolls INSIDE its own box
// (the `Table` of @paigasus/ui), so the page width is the control, and the long words must not widen the page.
test.describe('a narrow viewport', () => {
  const PAGES: readonly [string, string][] = [
    ['the attention table of the organization', `/agents/orgs/${ORG_ID}`],
    ['the event table of the inbox', EVENTS_TAB_PATH],
    ['the run list of the inbox', '/agents/orgs/' + ORG_ID + '/inboxes/0190a1f1-0000-7000-8000-00000000b001?tab=runs'],
    ['the approvals of the inbox', APPROVALS_TAB_PATH],
    ['the approvals of the organization', ORG_APPROVALS_PATH],
    ['the event page', EVENT_PATH],
  ];

  for (const [name, path] of PAGES) {
    test(`long names with no space on ${name} do not scroll the page sideways`, async ({ page, harness }) => {
      harness.useWorld({ ops: { longText: true, existingApproval: true, inboxBApproval: true } });
      // The login runs at the desktop width: the primary nav is collapsed at 360 px, and the login waits for it.
      await signIn(page, harness, '/agents/overview');
      await page.setViewportSize({ width: 360, height: 740 });
      await open(page, harness, path);
      await expect(page.locator('h1').first()).toBeVisible();
      // The page holds the long word, so a page that shows nothing cannot pass.
      expect(await page.locator('body').innerText()).toContain('w'.repeat(100));
      const sizes = await page.evaluate(() => ({ scrollWidth: document.documentElement.scrollWidth, clientWidth: document.documentElement.clientWidth }));
      expect(sizes.clientWidth).toBe(360);
      expect(sizes.scrollWidth).toBeLessThanOrEqual(sizes.clientWidth);
    });
  }
});
