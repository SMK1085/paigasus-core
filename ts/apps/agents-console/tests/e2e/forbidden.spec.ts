// SPDX-License-Identifier: Apache-2.0
//
// PermissionDenied of the agent host gives a REAL HTTP 403 inside the shell. `experimental.authInterrupts`
// (next.config.ts) is experimental: without this file, a Next upgrade that changes the flag can give the
// view status 200, and no other test sees it.
import { Code } from '@connectrpc/connect';
import type { Page } from '@playwright/test';
import { agentsError } from '@paigasus/console-core/testing';
import { forbiddenViewCorrelation } from './support/correlation';
import { signIn } from './support/login';
import { AGENTS_PATH, INBOXES_PATH } from './support/ops-page';
import { expect, test, type Harness } from './support/harness';
import { INBOX_A_AGENT_NAME, INBOX_B_AGENT_NAME } from './support/ops-world';
import { AGENTS_DESCRIPTOR, ORG_ID, UNKNOWN_AGENT_ID } from './support/world';

type CallFailed = { readonly event?: string; readonly fields?: { readonly method?: string; readonly request_correlation_id?: string } };

/** The `agents.call_failed` log lines in `output`. */
function callFailedLines(output: string): CallFailed[] {
  return output
    .split('\n')
    .filter((line) => line.includes('"agents.call_failed"'))
    .map((line) => JSON.parse(line) as CallFailed);
}

async function expectForbidden(page: Page, harness: Harness, path: string, ...methods: string[]): Promise<void> {
  const outputBefore = harness.serverOutput().length;

  const response = await page.goto(harness.url(path));

  expect(response?.status()).toBe(403);
  await expect(page.getByTestId('forbidden-view')).toBeVisible();
  // No title assertion (SMA-1111): the browser shows the title of the layout here, not the `metadata`
  // of forbidden.tsx or of (console)/not-found.tsx. See spec section 12.1.
  await expect(page.locator('h1')).toHaveCount(1);
  // The boundary renders INSIDE (console)/layout.tsx, so the shell stays.
  await expect(page.getByRole('navigation', { name: 'Primary' })).toBeVisible();

  // One log line for each denied call, with the id that proxy.ts made for this request. The view shows the same id.
  await expect.poll(() => callFailedLines(harness.serverOutput().slice(outputBefore)).length).toBe(methods.length);
  const lines = callFailedLines(harness.serverOutput().slice(outputBefore));
  expect(lines.map((line) => line.fields?.method).sort()).toEqual([...methods].sort());
  const [line] = lines;
  const correlationId = line?.fields?.request_correlation_id ?? '';
  expect(correlationId).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/);
  if (forbiddenViewCorrelation() === 'header') await expect(page.getByTestId('correlation-id')).toHaveText(correlationId);
  else await expect(page.getByTestId('correlation-id')).toHaveCount(0);
}

// SMA-799 changed the rule. A caller who may not list the agents of an organization (no role) can still own
// an inbox, so the organization page and the Inboxes page show their own inboxes. The organization page is a
// 403 only when the host has no `agents.operations` and the agent list is denied, or when both answers are
// denied.
test('a user with no role gets the organization page and their own inboxes, and not a 403', async ({ page, harness }) => {
  await signIn(page, harness, '/agents/overview');
  harness.useWorld({
    agents: {
      listAgents: () => {
        throw agentsError(Code.PermissionDenied, 'forbidden');
      },
    },
  });

  const response = await page.goto(harness.url(`/agents/orgs/${ORG_ID}`));
  expect(response?.status()).toBe(200);
  await expect(page.getByTestId('forbidden-view')).toHaveCount(0);
  await expect(page.getByRole('heading', { level: 2, name: 'Needs attention' })).toBeVisible();
  await expect(page.getByTestId('stat-agents')).toContainText('No access');
  // The organization page shows only the inboxes that need attention. Inbox B is healthy.
  await expect(page.getByTestId('attention-table').getByRole('link', { name: INBOX_A_AGENT_NAME })).toBeVisible();
  await expect(page.getByTestId('attention-table').getByRole('link', { name: INBOX_B_AGENT_NAME })).toHaveCount(0);

  // The Inboxes page shows all inboxes of the caller, so the healthy inbox shows there.
  const inboxes = await page.goto(harness.url(INBOXES_PATH));
  expect(inboxes?.status()).toBe(200);
  await expect(page.getByTestId('attention-table').getByRole('link', { name: INBOX_B_AGENT_NAME })).toBeVisible();
});

test('the Agents page gives a real HTTP 403 when both lists of agents are denied', async ({ page, harness }) => {
  await signIn(page, harness, '/agents/overview');
  harness.useWorld({ rights: 'none' });

  await expectForbidden(page, harness, AGENTS_PATH, 'ListAgents', 'ListExternalAgents');
});

test('the Inboxes page gives a real HTTP 403 for a denied inbox list', async ({ page, harness }) => {
  await signIn(page, harness, '/agents/overview');
  harness.useWorld({
    agents: {
      listOperatedInboxes: () => {
        throw agentsError(Code.PermissionDenied, 'forbidden');
      },
    },
  });

  await expectForbidden(page, harness, INBOXES_PATH, 'ListOperatedInboxes');
});

test('each list page gives a real HTTP 404 for an organization that is not a UUID', async ({ page, harness }) => {
  await signIn(page, harness, '/agents/overview');

  for (const path of ['/agents/orgs/not-a-uuid/agents', '/agents/orgs/not-a-uuid/inboxes']) {
    const response = await page.goto(harness.url(path));
    expect(response?.status(), path).toBe(404);
  }
});

test('a page that answers 404 shows the 404 view inside the console shell', async ({ page, harness }) => {
  await signIn(page, harness, '/agents/overview');

  const response = await page.goto(harness.url('/agents/orgs/not-a-uuid/agents'));

  expect(response?.status()).toBe(404);
  await expect(page.getByTestId('not-found-view')).toBeVisible();
  await expect(page.locator('h1')).toHaveCount(1);
  await expect(page.getByRole('navigation', { name: 'Primary' })).toBeVisible();
});

test('an unknown URL gives a real HTTP 404 with the 404 view of this console', async ({ page, harness }) => {
  await signIn(page, harness, '/agents/overview');

  const response = await page.goto(harness.url('/agents/no-such-page'));

  expect(response?.status()).toBe(404);
  await expect(page.getByTestId('root-not-found')).toBeVisible();
  await expect(page).toHaveTitle(/^Page not found/);
  await expect(page.locator('h1')).toHaveCount(1);
});

test('a host without agents.operations gives a real HTTP 403 for a denied ListAgents, with the forbidden view inside the console shell', async ({ page, harness }) => {
  await signIn(page, harness, '/agents/overview');
  harness.useWorld({
    agents: {
      listAgents: () => {
        throw agentsError(Code.PermissionDenied, 'forbidden');
      },
    },
  });
  harness.agentsHttp.setServiceInfo({ ...AGENTS_DESCRIPTOR, capabilities: ['agents.registry'] });

  await expectForbidden(page, harness, `/agents/orgs/${ORG_ID}`, 'ListAgents');
});

test('a denied agent list and a denied inbox list together give a real HTTP 403', async ({ page, harness }) => {
  await signIn(page, harness, '/agents/overview');
  harness.useWorld({
    agents: {
      listAgents: () => {
        throw agentsError(Code.PermissionDenied, 'forbidden');
      },
      listOperatedInboxes: () => {
        throw agentsError(Code.PermissionDenied, 'forbidden');
      },
    },
  });

  const response = await page.goto(harness.url(`/agents/orgs/${ORG_ID}`));
  expect(response?.status()).toBe(403);
  await expect(page.getByTestId('forbidden-view')).toBeVisible();
  await expect(page.getByRole('navigation', { name: 'Primary' })).toBeVisible();
});

test('an unknown agent is a real HTTP 403 too, because the host does not tell that it does not exist', async ({ page, harness }) => {
  await signIn(page, harness, '/agents/overview');

  await expectForbidden(page, harness, `/agents/orgs/${ORG_ID}/agents/${UNKNOWN_AGENT_ID}`, 'GetAgent');
});
