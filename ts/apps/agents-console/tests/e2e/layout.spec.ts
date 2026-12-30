// SPDX-License-Identifier: Apache-2.0
//
// A name and a model id of 120 characters with no space must wrap in a table cell. The real browser is
// the only control: `overflow-wrap: break-word` does not lower the min-content width of a cell in an
// auto-layout table, so the table grows wider than its box and scrolls sideways, and a class-string
// test cannot see that. The shell is `h-dvh overflow-hidden` and its `<main>` scrolls by itself, so the
// document never scrolls: the page checks measure `<main>`. The width is 1280 px, or 360 px in the narrow tests.
import type { Locator, Page } from '@playwright/test';
import { signIn } from './support/login';
import { callTool, FINISHED, say, sse, toolResult } from '../support/fake-agent-gateway';
import { expect, test } from './support/harness';
import { AGENTS_PATH, APPROVALS_TAB_PATH, EVENT_PATH, EVENTS_TAB_PATH, INBOXES_PATH, MEMORY_TAB_PATH, ORG_APPROVALS_PATH, open } from './support/ops-page';
import { agentId, agentPrn, EXTERNAL_AGENT_ID, LONG_NAME, LONG_TEXT_AGENT_INDEX, ORG_ID, ORG_PRN } from './support/world';

/** The `Table` of @paigasus/ui wraps the table in a box with `overflow-x: auto`. That box is the parent. */
async function expectNoSidewaysScroll(table: Locator): Promise<void> {
  const sizes = await table.locator('xpath=..').evaluate((box) => ({ scrollWidth: box.scrollWidth, clientWidth: box.clientWidth }));
  expect(sizes.clientWidth).toBeGreaterThan(0);
  expect(sizes.scrollWidth).toBeLessThanOrEqual(sizes.clientWidth);
}

/** The size of `<main>`, the box that scrolls in the shell. The document itself never scrolls. */
async function mainSize(page: Page): Promise<{ scrollWidth: number; clientWidth: number }> {
  return page.locator('main').evaluate((main) => ({ scrollWidth: main.scrollWidth, clientWidth: main.clientWidth }));
}

async function expectMainFits(page: Page): Promise<void> {
  const size = await mainSize(page);
  expect(size.clientWidth).toBeGreaterThan(0);
  expect(size.scrollWidth).toBeLessThanOrEqual(size.clientWidth);
}

// CONTROL. The check must be able to fail: a wide element in `<main>` makes `<main>` scroll sideways, and the
// document does not. Without this test a check on the document passes whatever the page holds.
test('the measure sees a wide element in main, and the document does not', async ({ page, harness }) => {
  harness.useWorld();
  await signIn(page, harness, '/agents/overview');
  await expectMainFits(page);
  await page.locator('main').evaluate((main) => {
    const wide = document.createElement('div');
    wide.style.width = '3000px';
    wide.textContent = 'wide';
    main.append(wide);
  });
  const size = await mainSize(page);
  expect(size.scrollWidth).toBeGreaterThan(size.clientWidth);
  const document_ = await page.evaluate(() => ({ scrollWidth: document.documentElement.scrollWidth, clientWidth: document.documentElement.clientWidth }));
  expect(document_.scrollWidth).toBeLessThanOrEqual(document_.clientWidth);
  await expect(expectMainFits(page)).rejects.toThrow();
});

test('a long agent name and model id wrap in the agent table and do not scroll the table sideways', async ({ page, harness }) => {
  await signIn(page, harness, '/agents/overview');
  harness.useWorld({ longText: true });

  await page.goto(harness.url(AGENTS_PATH));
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
  await expectMainFits(page);
});

// The host permits a label of 64 characters and an address of 2048 bytes (SMA-1041).
test('a long label, address and description of an external agent do not widen the list or the page, also at a narrow width', async ({ page, harness }) => {
  const id = agentId(2000);
  const agent = {
    agentPrn: agentPrn(id),
    orgPrn: ORG_PRN,
    label: 'l'.repeat(64),
    description: 'd'.repeat(512),
    url: `https://${'h'.repeat(60)}.${'h'.repeat(60)}.example.com/${'p'.repeat(1800)}`,
    healthPath: `/${'h'.repeat(255)}`,
    enabled: true,
    version: 1n,
  };
  harness.useWorld({ agents: { listExternalAgents: () => ({ agents: [agent] }), getExternalAgent: () => ({ agent }) } });
  await signIn(page, harness, '/agents/overview');
  for (const width of [1280, 360]) {
    await page.setViewportSize({ width, height: 740 });
    await open(page, harness, AGENTS_PATH);
    await expect(page.getByTestId('external-agent-table')).toContainText(agent.label);
    if (width === 1280) await expectNoSidewaysScroll(page.getByTestId('external-agent-table'));
    await expectMainFits(page);
    await open(page, harness, `${AGENTS_PATH}/external/${id}`);
    await expect(page.getByTestId('external-agent-url')).toContainText(agent.url);
    await expectMainFits(page);
    await page.getByTestId('external-agent-disable').click();
    await expect(page.getByRole('alertdialog')).toContainText(agent.label);
    await page.keyboard.press('Escape');
    await expect(page.getByRole('alertdialog')).toHaveCount(0);
  }
});

// The text of an agent with no space, on the call page (SMA-1069).
test('a long word in a question, an answer, a tool name, arguments and a result does not widen the call page, also at a narrow width', async ({ page, harness }) => {
  const word = 'w'.repeat(600);
  harness.gateway.setAnswer({ kind: 'stream', steps: [say('m', word), callTool('t', word, `{"a":"${word}"}`), toolResult('t', word), sse(FINISHED)] });
  await signIn(page, harness, `${AGENTS_PATH}/external/${EXTERNAL_AGENT_ID}/call`);
  await page.getByLabel('Message', { exact: true }).fill(word);
  await page.getByRole('button', { name: 'Send' }).click();
  await expect(page.getByTestId('call-run')).toHaveAttribute('data-end', 'done');
  await expect(page.getByTestId('tool-result')).toHaveText(word);
  for (const width of [1280, 360]) {
    await page.setViewportSize({ width, height: 740 });
    await expectMainFits(page);
  }
});

// A memory path of 256 bytes has no space: four parts of 63 characters. It sits in the list and in the title of the editor.
test('a memory path of 256 bytes does not widen the page, in the list and in the editor, also at a narrow width', async ({ page, harness }) => {
  const path = `/${['a', 'b', 'c', 'd'].map((letter) => letter.repeat(63)).join('/')}`;
  expect(Buffer.byteLength(path)).toBe(256);
  harness.useWorld({ ops: { memory: [[path, 'text\n']] } });
  await signIn(page, harness, '/agents/overview');
  for (const width of [1280, 360]) {
    await page.setViewportSize({ width, height: 740 });
    await open(page, harness, MEMORY_TAB_PATH);
    await expect(page.getByTestId('memory-files')).toContainText(path);
    await expectMainFits(page);
    await page.getByTestId('memory-open').click();
    await expect(page.getByTestId('memory-textarea')).toBeVisible();
    await expect(page.locator('#memory-editor-title')).toContainText(path);
    await expectMainFits(page);
  }
});

// The operator pages at a narrow viewport (a phone). Long names with no space sit in the attention table,
// the event table with its Replay button, the run list, the approvals and the event page. `<main>` must not
// scroll sideways. A table of seven columns is wider than 360 px by design and scrolls INSIDE its own box
// (the `Table` of @paigasus/ui), so the width of `<main>` is the control, and long words must not widen it.
test.describe('a narrow viewport', () => {
  const PAGES: readonly [string, string][] = [
    ['the attention table of the organization', `/agents/orgs/${ORG_ID}`],
    ['the inbox list of the organization', INBOXES_PATH],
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
      await expectMainFits(page);
    });
  }
});
