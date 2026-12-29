// SPDX-License-Identifier: Apache-2.0
//
// SMA-972: the agent host of the chart reaches IAM over TLS, and the agents console shows the agent
// list. The Agents page shows "This organization has no agents." only when the host reports
// `agents.registry` and ListAgents succeeded. The host asks IAM for both answers, over the TLS port with the CA of
// zones.iam.backend.grpcTls.caBundle. So this text proves the link. The list is empty because a release
// image has no test model.
//
// SMA-1064: the console calls ListAgents over TLS too, with the CA of agentHost.grpcTls.caBundle. No other
// CA of this job verifies the certificate of the agent host. So the same text also proves that link.
//
// The heading of the organization page proves the link of the CONSOLE itself to IAM: the name of the
// organization comes from its own gRPC calls (WhoAmI, ListRoleGrants, GetOrganization). When one fails,
// the page still loads, and the heading is the UUID.
//
// The spec makes its own organization, so a second run on the same cluster passes.
import { expect, test } from '@playwright/test';
import { loginAt, waitForHydration } from '../support/login';

const ROOT_USER = 'paigasus-kind-root';
/**
 * This spec runs first, so it causes the first discovery probes of the agent host and of IAM. A probe has
 * 1.5 s, and the one of the agent host waits for the first TLS connection to IAM. A failed probe stays in
 * the cache for 10 s. A render after that starts a new probe, and a later render shows its result. Until
 * then the Agents page has no agent list, or, with no answer of IAM, the organization page has the UUID as
 * its heading: the console reads the role grants only when the probe of IAM succeeded. This bound covers
 * both.
 */
const PROBE_DEADLINE_MS = 30_000;

test('SMA-972: the agents console lists the agents of an organization, with IAM behind TLS', async ({ page }) => {
  await loginAt(page, '/iam/orgs', ROOT_USER);
  const slug = `sma972-${Date.now().toString(36)}`;
  const orgName = `SMA-972 ${slug}`;
  await page.getByRole('button', { name: 'Add organization' }).click();
  const create = page.getByRole('dialog').getByRole('form', { name: 'Create organization' });
  await create.getByLabel('Slug').fill(slug);
  await create.getByLabel('Name').fill(orgName);
  await create.getByRole('button', { name: 'Create' }).click();
  await page.getByRole('region', { name: 'All organizations' }).getByRole('link', { name: orgName }).click();
  await page.waitForURL((url) => /^\/iam\/orgs\/[^/]+$/.test(url.pathname));
  const orgId = new URL(page.url()).pathname.split('/').at(-1) ?? '';
  expect(orgId).not.toBe('');

  const path = `/agents/orgs/${orgId}`;
  const agentsPath = `${path}/agents`;
  const heading = page.getByRole('heading', { level: 1 });
  const deadline = Date.now() + PROBE_DEADLINE_MS;
  for (;;) {
    const response = await page.goto(path);
    expect(response?.status(), `the document ${path} (403: IAM refused ReadAgents to Root)`).toBe(200);
    expect(new URL(page.url()).pathname, 'the agents console must accept the session of the IAM console').toBe(path);
    await waitForHydration(page);
    // The loop accepts a render only with this heading, so the heading needs no later navigation: a new
    // render can fail a probe again.
    const title = (await heading.count()) === 1 ? ((await heading.textContent())?.trim() ?? '') : '';
    const unnamed = title !== orgName;
    const list = await page.goto(agentsPath);
    expect(list?.status(), `the document ${agentsPath} (403: IAM refused ReadAgents to Root)`).toBe(200);
    await waitForHydration(page);
    const unavailable = (await page.getByText('Agents are not available').count()) > 0;
    if (!unavailable && !unnamed) break;
    if (Date.now() >= deadline) {
      const after = `after ${String(PROBE_DEADLINE_MS / 1000)} s`;
      if (unnamed) {
        throw new Error(
          `the agents console still shows the heading "${title}" and not the name "${orgName}" of the organization ${after}: the console itself cannot call IAM over gRPC, or its discovery probe of IAM fails (read the logs of the agents-console and iam-backend pods)`,
        );
      }
      throw new Error(
        `the agents console still shows "Agents are not available" ${after}: the agent host does not answer the discovery probe, or it cannot reach IAM over TLS (read the logs of the agent-host and iam-backend pods)`,
      );
    }
    await page.waitForTimeout(2_000);
  }

  // The page is the Agents page here. An error message first, so a failed ListAgents does not read as a
  // missing text: on this page a failed ListAgents is a page error.
  await expect(page.getByTestId('page-error'), 'the agents page shows an error: ListAgents failed').toHaveCount(0);
  const agents = page.getByTestId('agents-section');
  await expect(agents, 'the Agents page has no agent section').toBeVisible();
  await expect(agents.getByText('This organization has no agents.', { exact: true })).toBeVisible();
});
