// SPDX-License-Identifier: Apache-2.0
//
// The Logs pages against the REAL gateway listener and a REAL IAM (SMA-1164). The rows of logs.spec.ts
// use fakes, so they cannot prove a decision of IAM, a page token of the gateway or a count of the
// store. This file sorts before usage-gateway.spec.ts, whose last row stops the store.
import type { Page } from '@playwright/test';
import { probeRecordPage, probeUsageRecord, probeUsageReport } from '@paigasus/console-core/testing';
import { signIn } from './support/login';
import { denialsOf, MODELS, PEOPLE } from './support/iam-setup';
import { COMPLETION_TOKENS, expect, PROMPT_TOKENS, test, type UsageStack } from './support/usage-gateway-harness';

const MEMBER_LINE = 'You see your own calls. Calls of API keys are not included.';
const NOT_FOUND = 'Request not found';
const DAY = 86_400_000;

// A literal, as support/world.ts has: the PRN helpers of console-core are server-only.
const orgPrn = (orgId: string): string => `prn:pgs:iam:::organization/${orgId}`;
const teamPrn = (orgId: string, teamId: string): string => `prn:pgs:iam::${orgId}:team/${teamId}`;

const logsPath = (orgId: string): string => `/gateway/orgs/${orgId}/logs`;

/** The range of the preset "7 days" of the console: whole UTC days, and today is the last one. */
function sevenDays(): { since: Date; until: Date } {
  const until = Math.floor(Date.now() / DAY) * DAY + DAY;
  return { since: new Date(until - 7 * DAY), until: new Date(until) };
}

async function as(page: Page, stack: UsageStack, who: keyof typeof PEOPLE, path: string): Promise<void> {
  stack.idp.setUser(PEOPLE[who]);
  await signIn(page, stack, path);
}

const logRows = (page: Page) => page.getByTestId('log-row');

/** The link of one row to its record. */
const recordLink = (page: Page, text: string) => logRows(page).filter({ hasText: text }).first().getByRole('rowheader').getByRole('link');

/** The store writes a record after the answer, so the first render can be too early. */
async function reloadUntil(page: Page, check: () => Promise<void>): Promise<void> {
  await expect(async () => {
    await page.reload();
    await check();
  }).toPass({ timeout: 30_000 });
}

/** The path of the first record of the list that holds `text`, as the user of the page sees it. */
async function recordPathOf(page: Page, text: string): Promise<string> {
  const href = await recordLink(page, text).getAttribute('href');
  expect(href).toMatch(/\/logs\/[0-9a-f-]{36}$/);
  return href ?? '';
}

test('R63: an administrator sees each request, finds one and reads its cost (SMA-1164)', async ({ page, stack }) => {
  await as(page, stack, 'ada', logsPath(stack.seed.orgA.id));
  // 4 calls of ada, 2 of bob, and 1 of each of the two service accounts.
  await reloadUntil(page, async () => {
    await expect(logRows(page)).toHaveCount(8, { timeout: 1_000 });
  });
  await page.getByLabel('Model').selectOption(MODELS.expensive.name);
  await page.getByRole('button', { name: 'Apply' }).click();
  await page.waitForURL((url) => url.searchParams.get('model') === MODELS.expensive.name);
  await expect(logRows(page)).toHaveCount(1);
  await expect(logRows(page)).toContainText('$120.00');
  await expect(logRows(page)).toContainText(PEOPLE.ada.email);

  await recordLink(page, MODELS.expensive.name).click();
  await expect(page.locator('h1')).toHaveText('Request');
  const record = page.getByTestId('record-page');
  await expect(record).toContainText('$120');
  await expect(record).toContainText(`${PROMPT_TOKENS.toLocaleString('en-US')} input tokens`);
  await expect(record).toContainText(`${COMPLETION_TOKENS.toLocaleString('en-US')} output tokens`);
  await expect(record).toContainText(PEOPLE.ada.email);
});

test('R64: a member sees only their own requests, and IAM records no denial for the pages (SMA-1164)', async ({ page, stack }) => {
  const { orgA, team, platform, bob, carol } = stack.seed;
  const denials = async (actor: string): Promise<number> => (await denialsOf(stack.iam.httpUrl, platform.token, actor)).length;
  const before = await denials(bob.prn);

  await as(page, stack, 'bob', logsPath(orgA.id));
  await expect(page.getByText(MEMBER_LINE)).toBeVisible();
  await reloadUntil(page, async () => {
    await expect(logRows(page)).toHaveCount(2, { timeout: 1_000 });
  });
  await expect(page.getByText(MODELS.expensive.name)).toHaveCount(0);
  await expect(page.getByText(MODELS.serviceOnly.name)).toHaveCount(0);
  await expect(page.getByRole('columnheader', { name: 'Caller' })).toHaveCount(0);
  await recordLink(page, MODELS.cheap.name).click();
  await expect(page.getByTestId('record-page')).toContainText('Tokens and cost');

  // The control. One call of another person that IAM must deny proves that the reader sees a new
  // record. IAM writes the records in order, so each record of the pages above is there when this one
  // is there. carol is the actor, because R58 reads the full list of the denials of bob.
  const carolBefore = await denials(carol.prn);
  expect(await probeUsageReport({ baseUrl: stack.gatewayGrpcUrl, caCertPem: stack.tls.caCert, bearer: carol.token, scopePrn: teamPrn(orgA.id, team.id), now: new Date() })).toBe('PermissionDenied');
  await expect.poll(() => denials(carol.prn), { timeout: 30_000 }).toBeGreaterThan(carolBefore);
  expect(await denials(bob.prn)).toBe(before);
});

test('R65: a record of another person and an unknown id give the same answer (SMA-1164)', async ({ page, stack }) => {
  const { orgA, orgB, ada, bob, carol } = stack.seed;
  const probe = { baseUrl: stack.gatewayGrpcUrl, caCertPem: stack.tls.caCert, now: new Date() };
  const page1 = (bearer: string, scopePrn: string, model?: string) => probeRecordPage({ ...probe, ...sevenDays(), bearer, scopePrn, ...(model === undefined ? {} : { model }) });
  // Only ada called the expensive model. The store writes a record after the answer of the call.
  await expect.poll(async () => (await page1(ada.token, orgPrn(orgA.id), MODELS.expensive.name)).ids.length, { timeout: 30_000 }).toBe(1);
  const ofAda = (await page1(ada.token, orgPrn(orgA.id), MODELS.expensive.name)).ids[0] ?? '';
  await expect.poll(async () => (await page1(carol.token, orgPrn(orgB.id))).ids.length, { timeout: 30_000 }).toBeGreaterThan(0);
  const ofOrgB = (await page1(carol.token, orgPrn(orgB.id))).ids[0] ?? '';
  expect(ofAda).not.toBe('');

  const record = (bearer: string, scopePrn: string, id: string) => probeUsageRecord({ ...probe, bearer, scopePrn, id });
  // The control: each id is a record for the person who owns it.
  expect(await record(ada.token, orgPrn(orgA.id), ofAda)).toEqual({ code: 'Ok', reason: null });
  expect(await record(carol.token, orgPrn(orgB.id), ofOrgB)).toEqual({ code: 'Ok', reason: null });
  for (const id of [ofAda, ofOrgB, crypto.randomUUID(), 'abc']) {
    expect(await record(bob.token, orgPrn(orgA.id), id)).toEqual({ code: 'NotFound', reason: 'usage-record-not-found' });
  }
  // The scope is authorized before the id, so a scope of another organization is refused, also for a
  // record that is there. carol is the caller: R58 reads the full list of the denials of bob.
  expect((await record(carol.token, orgPrn(orgA.id), ofAda)).code).toBe('PermissionDenied');

  await as(page, stack, 'bob', logsPath(orgA.id));
  // The control: bob opens a record of bob.
  const own = await recordPathOf(page, MODELS.cheap.name);
  expect((await page.goto(stack.url(own)))?.status()).toBe(200);
  const answers: string[] = [];
  for (const id of [ofAda, crypto.randomUUID()]) {
    const response = await page.goto(stack.url(`${logsPath(orgA.id)}/${id}`));
    expect(response?.status()).toBe(404);
    await expect(page.locator('h1')).toHaveText(NOT_FOUND);
    answers.push(await page.getByRole('main').innerText());
  }
  expect(answers[0]).toBe(answers[1]);
});

test('R66: a team administrator with no organization role reads the logs of the team (SMA-1164)', async ({ page, stack }) => {
  const { orgA, team, ada } = stack.seed;
  const teamPath = `/gateway/orgs/${orgA.id}/teams/${team.id}`;
  await as(page, stack, 'dana', `${teamPath}/usage`);
  expect((await page.goto(stack.url(logsPath(orgA.id))))?.status()).toBe(403);

  await page.goto(stack.url(`${teamPath}/usage`));
  await page.getByTestId('node-logs').click();
  await page.waitForURL((url) => url.pathname === `${teamPath}/logs`);
  await expect(page.locator('h1')).toHaveText('Platform Team');
  await reloadUntil(page, async () => {
    await expect(logRows(page)).toHaveCount(1, { timeout: 1_000 });
  });
  await expect(logRows(page)).toContainText(MODELS.serviceOnly.name);
  await recordLink(page, MODELS.serviceOnly.name).click();
  await page.waitForURL((url) => url.pathname.startsWith(`${teamPath}/logs/`));
  await expect(page.getByTestId('record-page')).toContainText('team-bot');

  // A record of ada is not in the team.
  const probe = { baseUrl: stack.gatewayGrpcUrl, caCertPem: stack.tls.caCert, now: new Date() };
  const expensive = { ...probe, ...sevenDays(), bearer: ada.token, scopePrn: orgPrn(orgA.id), model: MODELS.expensive.name };
  await expect.poll(async () => (await probeRecordPage(expensive)).ids.length, { timeout: 30_000 }).toBe(1);
  const ofAda = (await probeRecordPage(expensive)).ids[0] ?? '';
  expect((await page.goto(stack.url(`${teamPath}/logs/${ofAda}`)))?.status()).toBe(404);
  await expect(page.locator('h1')).toHaveText(NOT_FOUND);
});

test('R67: an older link stays valid, and a changed token is refused (SMA-1164)', async ({ page, stack }) => {
  const { orgA, ada } = stack.seed;
  const range = sevenDays();
  const probe = { baseUrl: stack.gatewayGrpcUrl, caCertPem: stack.tls.caCert, bearer: ada.token, scopePrn: orgPrn(orgA.id), now: new Date(), ...range };
  // The store writes a record after the answer of the call, so wait for all 8 records.
  await expect.poll(async () => (await probeRecordPage({ ...probe, pageSize: 50 })).ids.length, { timeout: 30_000 }).toBe(8);
  const first = await probeRecordPage(probe);
  const all = await probeRecordPage({ ...probe, pageSize: 50 });
  expect(first.nextPageToken).not.toBe('');
  const older = (token: string): string => stack.url(`${logsPath(orgA.id)}?at=${String(range.until.getTime() / 1000)}&pageToken=${token}`);

  await as(page, stack, 'ada', logsPath(orgA.id));
  await page.goto(older(first.nextPageToken));
  await expect(logRows(page)).toHaveCount(all.ids.length - 1);
  await expect(logRows(page).first().getByRole('rowheader').getByRole('link')).toHaveAttribute('href', new RegExp(`/logs/${all.ids[1] ?? ''}$`));

  // A character of the digest at the end of the token. The last one can hold unused bits.
  const at = first.nextPageToken.length - 3;
  const changed = `${first.nextPageToken.slice(0, at)}${first.nextPageToken[at] === 'A' ? 'B' : 'A'}${first.nextPageToken.slice(at + 1)}`;
  await page.goto(older(changed));
  await expect(page.getByText('This page link is not valid any more.')).toBeVisible();
  await expect(logRows(page)).toHaveCount(0);
});

test('R68: a link of a Spend row opens the list with the requests of that row (SMA-1164)', async ({ page, stack }) => {
  const { orgA } = stack.seed;
  const spend = `/gateway/orgs/${orgA.id}/spend`;
  const row = (region: string, text: string) =>
    page
      .getByRole('region', { name: region })
      .getByRole('row')
      .filter({ has: page.getByRole('rowheader', { name: text }) });
  // `requests` is the place of the cell "Requests" after the name: Key prefix (keys only), Spend,
  // Requests, No price.
  const cases = [
    { region: 'By model', name: MODELS.cheap.name, requests: 1, count: 4 },
    { region: 'By API key', name: 'ci-bot', requests: 2, count: 1 },
    { region: 'By team', name: 'Platform Team', requests: 1, count: 1 },
  ];
  await as(page, stack, 'ada', spend);
  for (const { region, name, requests, count } of cases) {
    await page.goto(stack.url(spend));
    await reloadUntil(page, async () => {
      await expect(row(region, name).getByRole('cell').nth(requests)).toHaveText(String(count), { timeout: 1_000 });
    });
    await row(region, name).getByRole('link', { name }).click();
    await page.waitForURL((url) => url.pathname === logsPath(orgA.id) && url.searchParams.has('at'));
    await expect(logRows(page)).toHaveCount(count);
  }

  await page.goto(stack.url(spend));
  await expect(page.getByText('1 request has no price')).toBeVisible();
  await page.getByRole('link', { name: 'Show the requests with no price' }).click();
  await page.waitForURL((url) => url.pathname === logsPath(orgA.id) && url.searchParams.get('noprice') === '1');
  await expect(logRows(page)).toHaveCount(1);
  await expect(logRows(page)).toContainText(MODELS.unpriced.name);
});

// IAM has no delete for a team: an archive is the only removal. The usage report keeps the row of an
// archived team, so its link must still open the requests.
test('R69: the link of an archived team opens its requests, and an unknown team is refused (SMA-1164)', async ({ page, stack }) => {
  const { orgA, team, platform } = stack.seed;
  const usage = `/gateway/orgs/${orgA.id}/usage`;
  const setArchived = async (action: 'archive' | 'restore'): Promise<void> => {
    const response = await fetch(`${stack.iam.httpUrl}/v1/teams/${team.id}/${action}`, { method: 'POST', headers: { authorization: `Bearer ${platform.token}` } });
    expect(response.status).toBe(200);
  };
  const followTeamRow = async (): Promise<void> => {
    await page.goto(stack.url(usage));
    const link = page.getByRole('region', { name: 'By team' }).getByRole('link', { name: 'Platform Team' });
    await reloadUntil(page, async () => {
      await expect(link).toBeVisible({ timeout: 1_000 });
    });
    await link.click();
    await page.waitForURL((url) => url.pathname === logsPath(orgA.id) && url.searchParams.get('team') === team.id);
    await expect(logRows(page)).toHaveCount(1);
    await expect(logRows(page)).toContainText(MODELS.serviceOnly.name);
    await recordLink(page, MODELS.serviceOnly.name).click();
    await expect(page.getByTestId('record-page')).toContainText('team-bot');
  };
  await as(page, stack, 'ada', usage);
  await followTeamRow();
  await expect(page.getByText('Archived', { exact: true })).toHaveCount(0);

  await setArchived('archive');
  try {
    await followTeamRow();
    await expect(page.getByText('Archived', { exact: true })).toBeVisible();
  } finally {
    // The other rows of this stack use the team.
    await setArchived('restore');
  }

  // A typed id that IAM does not know gets the refusal view, not a list.
  expect((await page.goto(stack.url(`${logsPath(orgA.id)}?team=00000000-0000-7000-8000-000000000000`)))?.status()).toBe(403);
  await expect(page.getByText('You do not have access')).toBeVisible();
  await expect(logRows(page)).toHaveCount(0);
});
