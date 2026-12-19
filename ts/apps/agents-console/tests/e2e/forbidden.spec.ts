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
import { ORG_ID, UNKNOWN_AGENT_ID } from './support/world';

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

test('a denied ListAgents is a real HTTP 403, with the forbidden view inside the console shell', async ({ page, harness }) => {
  await signIn(page, harness, '/agents/overview');
  harness.useWorld({
    agents: {
      listAgents: () => {
        throw agentsError(Code.PermissionDenied, 'forbidden');
      },
    },
  });

  await expectForbidden(page, harness, `/agents/orgs/${ORG_ID}`, 'ListAgents');
});

test('an unknown agent is a real HTTP 403 too, because the host does not tell that it does not exist', async ({ page, harness }) => {
  await signIn(page, harness, '/agents/overview');

  await expectForbidden(page, harness, `/agents/orgs/${ORG_ID}/agents/${UNKNOWN_AGENT_ID}`, 'GetAgent');
});
