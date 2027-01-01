// SPDX-License-Identifier: Apache-2.0
//
// The usage pages against the REAL gateway listener and a REAL IAM (SMA-1159). The other usage rows
// (usage.spec.ts) use fakes, so they cannot prove a decision of IAM or a number of the store.
import type { Page } from '@playwright/test';
import { probeUsageReport } from '@paigasus/console-core/testing';
import { signIn } from './support/login';
import { denialsOf, MODELS, PEOPLE } from './support/iam-setup';
import { COMPLETION_TOKENS, expect, PROMPT_TOKENS, test, type UsageStack } from './support/usage-gateway-harness';

const MEMBER_LINE = 'You see your own calls. Calls of API keys are not included.';
const READ_ACTIONS = ['ReadUsage', 'ReadOwnUsage'];

// A literal, as support/world.ts has: the PRN helpers of console-core are server-only.
const teamPrn = (orgId: string, teamId: string): string => `prn:pgs:iam::${orgId}:team/${teamId}`;

const usagePath = (orgId: string): string => `/gateway/orgs/${orgId}/usage`;
const spendPath = (orgId: string): string => `/gateway/orgs/${orgId}/spend`;

async function as(page: Page, stack: UsageStack, who: keyof typeof PEOPLE, path: string): Promise<void> {
  stack.idp.setUser(PEOPLE[who]);
  await signIn(page, stack, path);
}

/** The body rows of one table of a card. */
const rows = (page: Page, region: string) =>
  page
    .getByRole('region', { name: region })
    .getByRole('row')
    .filter({ has: page.getByRole('rowheader') });

/** The store writes a record after the answer, so the first render can be too early. */
async function reloadUntil(page: Page, check: () => Promise<void>): Promise<void> {
  await expect(async () => {
    await page.reload();
    await check();
  }).toPass({ timeout: 30_000 });
}

test('R54: an organization administrator sees each call of the organization (SMA-1159)', async ({ page, stack }) => {
  await as(page, stack, 'ada', usagePath(stack.seed.orgA.id));
  await reloadUntil(page, async () => {
    // 4 calls of two people, and 1 each of the other three models.
    await expect(rows(page, 'By model').filter({ hasText: MODELS.cheap.name }).getByRole('cell').first()).toHaveText('4', { timeout: 1_000 });
    await expect(rows(page, 'By model')).toHaveCount(4, { timeout: 1_000 });
  });
  // The token counts of the mock, for the 4 calls. The cells after the name: Requests, Failed,
  // Refused, Input, Output.
  const cheap = rows(page, 'By model').filter({ hasText: MODELS.cheap.name }).getByRole('cell');
  await expect(cheap.nth(3)).toHaveText((4 * PROMPT_TOKENS).toLocaleString('en-US'));
  await expect(cheap.nth(4)).toHaveText((4 * COMPLETION_TOKENS).toLocaleString('en-US'));
  await expect(page.getByRole('region', { name: 'By API key' }).getByText('ci-bot')).toBeVisible();
  await expect(page.getByText(MEMBER_LINE)).toHaveCount(0);
  await page.goto(stack.url(spendPath(stack.seed.orgA.id)));
  await expect(rows(page, 'By model').filter({ hasText: MODELS.unpriced.name }).getByRole('cell', { name: 'No price', exact: true })).toBeVisible();
  // 1200 tokens at 100000 USD for each one million tokens.
  await expect(rows(page, 'By model').filter({ hasText: MODELS.expensive.name }).getByRole('cell').first()).toHaveText('$120.00');
  await expect(page.getByText('1 request has no price')).toBeVisible();
  await expect(page.getByRole('region', { name: 'By user' }).getByText(PEOPLE.bob.email)).toBeVisible();
});

test('R55: Usage ranks the models by requests, and Spend ranks them by cost (SMA-1159)', async ({ page, stack }) => {
  await as(page, stack, 'ada', usagePath(stack.seed.orgA.id));
  await expect(rows(page, 'By model').first()).toContainText(MODELS.cheap.name);
  await page.goto(stack.url(spendPath(stack.seed.orgA.id)));
  await expect(rows(page, 'By model').first()).toContainText(MODELS.expensive.name);
  // The model with no price has no sum, so it comes after each model with one.
  await expect(rows(page, 'By model').last()).toContainText(MODELS.unpriced.name);
});

test('R56: a member sees only their own calls (SMA-1159)', async ({ page, stack }) => {
  await as(page, stack, 'bob', usagePath(stack.seed.orgA.id));
  await expect(page.getByText(MEMBER_LINE)).toBeVisible();
  await reloadUntil(page, async () => {
    await expect(rows(page, 'By model')).toHaveCount(2, { timeout: 1_000 });
  });
  await expect(rows(page, 'By model').filter({ hasText: MODELS.cheap.name }).getByRole('cell').first()).toHaveText('1');
  await expect(page.getByText(MODELS.expensive.name)).toHaveCount(0);
  await expect(page.getByText(MODELS.serviceOnly.name)).toHaveCount(0);
  await expect(page.getByRole('region', { name: 'By API key' })).toHaveCount(0);
});

test('R57: a team PRN with the organization of another tenant is refused (SMA-1159)', async ({ page, stack }) => {
  const { orgA, orgB, team, ada, carol } = stack.seed;
  const probe = (bearer: string, scopePrn: string) => probeUsageReport({ baseUrl: stack.gatewayGrpcUrl, caCertPem: stack.tls.caCert, bearer, scopePrn, now: new Date() });
  // The real PRN of the team gives an answer to the administrator of its organization.
  expect(await probe(ada.token, teamPrn(orgA.id, team.id))).toBe('Ok');
  // The administrator of organization B names organization B and the team of organization A.
  expect(await probe(carol.token, teamPrn(orgB.id, team.id))).toBe('PermissionDenied');
  expect(await probe(carol.token, teamPrn(orgA.id, team.id))).toBe('PermissionDenied');

  await as(page, stack, 'carol', usagePath(orgB.id));
  const response = await page.goto(stack.url(`/gateway/orgs/${orgB.id}/teams/${team.id}/usage`));
  expect([403, 404]).toContain(response?.status());
  await expect(page.getByText('Platform Team')).toHaveCount(0);
  await expect(page.getByText(MODELS.cheap.name)).toHaveCount(0);
});

test('R58: the pages of a member write no denial record in IAM (SMA-1159)', async ({ page, stack }) => {
  const { orgA, team, platform, bob } = stack.seed;
  await as(page, stack, 'bob', usagePath(orgA.id));
  await expect(page.getByText(MEMBER_LINE)).toBeVisible();
  await page.goto(stack.url(spendPath(orgA.id)));
  await expect(page.locator('h1')).toHaveText('Spend');
  // A member of a team opens the team. There is no tab Usage, so no click can end in a denial.
  await page.goto(stack.url(`/gateway/orgs/${orgA.id}/teams/${team.id}`));
  await expect(page.getByRole('navigation', { name: 'Sections' }).getByRole('link', { name: 'Models' })).toBeVisible();
  await expect(page.getByRole('navigation', { name: 'Sections' }).getByRole('link', { name: 'Usage' })).toHaveCount(0);

  // The control. One call that IAM must deny proves that the reader sees a record. IAM writes the
  // records in order, so each record of the pages above is there when this one is there.
  const scopePrn = teamPrn(orgA.id, team.id);
  expect(await probeUsageReport({ baseUrl: stack.gatewayGrpcUrl, caCertPem: stack.tls.caCert, bearer: bob.token, scopePrn, now: new Date() })).toBe('PermissionDenied');
  const usageDenials = async () => (await denialsOf(stack.iam.httpUrl, platform.token, bob.prn)).filter((entry) => READ_ACTIONS.some((action) => entry.action.includes(action)));
  await expect.poll(async () => (await usageDenials()).length, { timeout: 30_000 }).toBeGreaterThan(0);
  const all = await denialsOf(stack.iam.httpUrl, platform.token, bob.prn);
  expect(all.map((entry) => `${entry.action} ${entry.resource_prn ?? ''}`)).toEqual([`ReadUsage ${scopePrn}`]);

  // The direct URL stays 403: the tab is hidden, and the gateway still decides.
  const response = await page.goto(stack.url(`/gateway/orgs/${orgA.id}/teams/${team.id}/usage`));
  expect(response?.status()).toBe(403);
});

test('R59: usage on with no grpc_addr shows that usage is not available (SMA-1159)', async ({ page, stack }) => {
  const other = await stack.withoutListener();
  stack.idp.setUser(PEOPLE.ada);
  await signIn(page, { idp: stack.idp, url: other.url }, usagePath(stack.seed.orgA.id));
  await expect(page.getByTestId('usage-unavailable')).toHaveText('Usage is not available on this deployment.');
  await expect(page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Usage', exact: true })).toHaveCount(0);
  await page.goto(other.url(spendPath(stack.seed.orgA.id)));
  await expect(page.getByTestId('usage-unavailable')).toBeVisible();
});

// This row stops the store, so it is the last row of the file.
test('R60: with the store down the menu keeps the entry, the page says so, and a chat call still works (SMA-1159)', async ({ page, stack }) => {
  await as(page, stack, 'ada', usagePath(stack.seed.orgA.id));
  await stack.stopUsageStore();
  await page.reload();
  await expect(page.getByRole('heading', { name: 'Usage is not available' })).toBeVisible({ timeout: 20_000 });
  await expect(page.getByText('The gateway or its usage store did not answer. Try again in a moment.')).toBeVisible();
  await expect(page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Usage', exact: true })).toBeVisible();
  expect(await stack.chat(stack.seed.ada.token, MODELS.cheap.name)).toBe(200);
});
