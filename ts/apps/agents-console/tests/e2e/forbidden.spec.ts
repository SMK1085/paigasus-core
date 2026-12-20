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
import { expect, test, type Harness } from './support/harness';
import { INBOX_B_AGENT_NAME } from './support/ops-world';
import { AGENTS_DESCRIPTOR, ORG_ID, UNKNOWN_AGENT_ID } from './support/world';

type CallFailed = { readonly event?: string; readonly fields?: { readonly method?: string; readonly request_correlation_id?: string } };

/** The `agents.call_failed` log lines in `output`. */
function callFailedLines(output: string): CallFailed[] {
  return output
    .split('\n')
    .filter((line) => line.includes('"agents.call_failed"'))
    .map((line) => JSON.parse(line) as CallFailed);
}

async function expectForbidden(page: Page, harness: Harness, path: string, method: string): Promise<void> {
  const outputBefore = harness.serverOutput().length;

  const response = await page.goto(harness.url(path));

  expect(response?.status()).toBe(403);
  await expect(page.getByTestId('forbidden-view')).toBeVisible();
  // The boundary renders INSIDE (console)/layout.tsx, so the shell stays.
  await expect(page.getByRole('navigation', { name: 'Primary' })).toBeVisible();

  // One log line, with the id that proxy.ts made for this request. The view shows the same id.
  await expect.poll(() => callFailedLines(harness.serverOutput().slice(outputBefore)).length).toBe(1);
  const [line] = callFailedLines(harness.serverOutput().slice(outputBefore));
  expect(line?.fields?.method).toBe(method);
  const correlationId = line?.fields?.request_correlation_id ?? '';
  expect(correlationId).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/);
  if (forbiddenViewCorrelation() === 'header') await expect(page.getByTestId('correlation-id')).toHaveText(correlationId);
  else await expect(page.getByTestId('correlation-id')).toHaveCount(0);
}

// SMA-799 changed the rule. A caller who may not list the agents of an organization (no role) can still own
// an inbox, so the organization page shows their own inboxes. The page is a 403 only when the host has no
// `agents.operations` and the agent list is denied, or when both answers are denied.
test('a user with no role gets the page with their own inboxes, and not a 403', async ({ page, harness }) => {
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
  await expect(page.getByRole('heading', { level: 2, name: 'Your inboxes' })).toBeVisible();
  // The default filter for this caller is `all`: a healthy inbox shows too. The agent section is hidden.
  await expect(page.getByTestId('attention-table').getByRole('link', { name: INBOX_B_AGENT_NAME })).toBeVisible();
  await expect(page.getByTestId('agents-section')).toHaveCount(0);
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
