// SPDX-License-Identifier: Apache-2.0
//
// The main flow: overview, organization, Agents page, second page, agent, inbox. The test CLICKS each link, because
// only a real build proves the basePath: ZoneLink removes /agents from the href, and Next adds it
// again. A lost or doubled prefix gives another URL.
import { signIn } from './support/login';
import { AGENTS_PATH, openFromMenu } from './support/ops-page';
import { expect, test } from './support/harness';
import { AGENT_COUNT, agentId, agentName, agentPrn, ORG_ID, ORG_NAME, ORG_PRN, PAGE_2_TOKEN } from './support/world';

test('a user goes from the overview to the second page of agents, to one agent and its inbox', async ({ page, harness }) => {
  const callsBefore = harness.agents.registryCalls.length;
  const { accessToken } = await signIn(page, harness, '/agents/overview');
  await expect(page.getByTestId('agents-state')).toHaveAttribute('data-state', 'available');
  // A document navigation deletes this mark. So at the end, the mark proves that each click was a client
  // navigation of the zone, not a plain <a>.
  await page.evaluate(() => {
    document.documentElement.dataset['e2eMark'] = 'kept';
  });

  const orgPath = `/agents/orgs/${ORG_ID}`;
  await page.getByTestId('your-organizations').getByRole('link', { name: ORG_NAME }).click();
  await expect(page.getByRole('heading', { level: 1, name: ORG_NAME })).toBeVisible();
  expect(page.url()).toBe(harness.url(orgPath));
  await openFromMenu(page, 'Agents');
  await expect(page.getByRole('heading', { level: 1, name: 'Agents' })).toBeVisible();
  expect(page.url()).toBe(harness.url(AGENTS_PATH));
  const rows = page.getByTestId('agent-table').locator('tbody tr');
  await expect(rows).toHaveCount(AGENT_COUNT - 1);

  await page.getByRole('navigation', { name: 'Agents pages' }).getByRole('link', { name: 'Next' }).click();
  await expect(rows).toHaveCount(1);
  const second = new URL(page.url());
  expect(second.origin + second.pathname).toBe(harness.url(AGENTS_PATH));
  // The cursor needs URL encoding. The fake host refuses any other value.
  expect([...second.searchParams]).toEqual([['pageToken', PAGE_2_TOKEN]]);

  const last = agentId(AGENT_COUNT);
  await rows.getByRole('link', { name: agentName(AGENT_COUNT) }).click();
  await expect(page.getByRole('heading', { level: 1, name: agentName(AGENT_COUNT) })).toBeVisible();
  expect(page.url()).toBe(harness.url(`${orgPath}/agents/${last}`));
  await expect(page.getByTestId('agent-instructions')).toHaveText('Answer in short sentences.');
  // The last agent has no inbox in the fake host: only the agents of inbox A and inbox B have one (ops-world.ts).
  await expect(page.getByTestId('agent-inboxes').getByText('This agent has no inboxes.')).toBeVisible();

  await expect(page.locator('html')).toHaveAttribute('data-e2e-mark', 'kept');

  // The host got each call one time, with the token of the user: ListAgents for the organization page and
  // for each of the two pages of the list. A prefetch of a row or of the Agents crumb makes more calls.
  const calls = harness.agents.registryCalls.slice(callsBefore);
  expect(calls.map((call) => call.method)).toEqual(['ListAgents', 'ListAgents', 'ListAgents', 'GetAgent', 'ListInboxes']);
  expect(new Set(calls.map((call) => call.authorization))).toEqual(new Set([`Bearer ${accessToken}`]));
  expect(calls[0]?.request).toMatchObject({ orgPrn: ORG_PRN, pageToken: '' });
  expect(calls[3]?.request).toMatchObject({ agentPrn: agentPrn(last) });
});
