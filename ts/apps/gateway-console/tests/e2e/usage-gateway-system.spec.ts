// SPDX-License-Identifier: Apache-2.0
//
// The system calls of the tool policy judge in the console (SMA-1174), against the REAL gateway, a
// REAL IAM and the real usage store. A second gateway has the judge on for organization C; the judge
// model and the vendor are fakes. Only these rows make calls for organization C, because other rows
// count the records of organizations A and B exactly. This file sorts before usage-gateway.spec.ts,
// whose last row stops the store.
import type { Page } from '@playwright/test';
import { probeRecordPage, probeUsageRecord } from '@paigasus/console-core/testing';
import { signIn } from './support/login';
import { JUDGED_MODEL, PEOPLE } from './support/iam-setup';
import { expect, test, type UsageStack } from './support/usage-gateway-harness';

const NOT_FOUND = 'Request not found';
const NEW_NOTE = 'The operator pays for this call. It has no price here.';
const OLD_NOTE = 'The model had no price when the call ran.';
const PARENT_NOTE = /the link shows no request/;
const JUDGE_LINK = 'Show the judge calls of this request';
const DAY = 86_400_000;

// A literal, as support/world.ts has: the PRN helpers of console-core are server-only.
const orgPrn = (orgId: string): string => `prn:pgs:iam:::organization/${orgId}`;
const logsPath = (orgId: string): string => `/gateway/orgs/${orgId}/logs`;

const logRows = (page: Page) => page.getByTestId('log-row');

async function as(page: Page, stack: UsageStack, who: keyof typeof PEOPLE, path: string): Promise<void> {
  stack.idp.setUser(PEOPLE[who]);
  await signIn(page, stack, path);
}

/** The ids of the records of organization C that `bearer` sees now, the newest first. */
async function idsOf(stack: UsageStack, bearer: string, system: boolean): Promise<readonly string[]> {
  const now = new Date();
  const range = { since: new Date(now.getTime() - 2 * DAY), until: new Date(now.getTime() + DAY) };
  const page = await probeRecordPage({ baseUrl: stack.gatewayGrpcUrl, caCertPem: stack.tls.caCert, bearer, scopePrn: orgPrn(stack.seed.orgC.id), now, ...range, pageSize: 50, system });
  return page.ids;
}

/** The store writes a record after the gateway has it, so wait for `count` records of the real API. */
async function waitForRecords(stack: UsageStack, bearer: string, system: boolean, count: number): Promise<readonly string[]> {
  await expect.poll(async () => (await idsOf(stack, bearer, system)).length, { timeout: 30_000 }).toBe(count);
  return idsOf(stack, bearer, system);
}

/** The link of the first row of the list to its record. */
const firstRecord = (page: Page) => logRows(page).first().getByRole('rowheader').getByRole('link');

test('R70: an administrator sees the judge call of a request (SMA-1174)', async ({ page, stack }) => {
  const { orgC, erin, frank } = stack.seed;
  const judge = await stack.withJudge();
  // Sign in before the call, so the call is not held open during the sign-in.
  await as(page, stack, 'erin', logsPath(orgC.id));

  // The fake vendor holds the end of its answer. So the judge call has its record, and the request
  // that caused it does not: this is the state of a parent that is not there.
  const record = page.getByTestId('record-page');
  const references = page.getByRole('region', { name: 'References' });
  const parent = references.getByRole('link');
  const call = judge.judgedCall(frank.token);
  let judged: string;
  let judgeUrl: string;
  // A failure before the release must not leave the call open.
  try {
    [judged = ''] = await waitForRecords(stack, erin.token, true, 1);
    expect(await idsOf(stack, erin.token, false)).toEqual([]);
    judgeUrl = stack.url(`${logsPath(orgC.id)}/${judged}`);
    await page.goto(judgeUrl);
    await expect(references.getByText(PARENT_NOTE)).toBeVisible();
    await expect(parent).toHaveCount(1);
    await parent.click();
    await expect(page.locator('h1')).toHaveText(NOT_FOUND);
    call.release();
    expect(await call.answer).toBe(200);
  } finally {
    call.end();
  }
  const [request] = await waitForRecords(stack, erin.token, false, 1);

  await page.goto(stack.url(`${logsPath(orgC.id)}?calls=system`));
  await expect(logRows(page)).toHaveCount(1);
  await expect(logRows(page)).toContainText('Tool policy judge');
  // A verdict with its tokens. A failed judge call shows "Upstream error" and no "No price".
  await expect(logRows(page)).toContainText('Succeeded');
  await expect(logRows(page)).toContainText('No price');
  // The fake judge waits before its answer, so the last column, "Duration", is above 0 ms.
  await expect(logRows(page).getByRole('cell').last()).toHaveText(/^([1-9]\d* ms|\d+\.\d s)$/);
  await expect(firstRecord(page)).toHaveAttribute('href', `${logsPath(orgC.id)}/${judged}`);
  await firstRecord(page).click();

  await expect(record).toContainText('Tool policy judge');
  await expect(record).toContainText('300');
  await expect(record).toContainText(NEW_NOTE);
  await expect(record).not.toContainText(OLD_NOTE);
  await expect(references.getByRole('link', { name: JUDGE_LINK })).toHaveCount(0);

  // The link of the judge record that gave "Request not found" now opens the user call.
  await page.goto(judgeUrl);
  await expect(parent).toHaveAttribute('href', `${logsPath(orgC.id)}/${request ?? ''}`);
  await parent.click();
  await expect(page.locator('h1')).toHaveText('Request');
  await expect(record).toContainText(JUDGED_MODEL.name);
  await expect(record).toContainText('User call');

  // A second judged request. So the system calls hold two records, and the filter of the link must
  // leave one out.
  const second = judge.judgedCall(frank.token);
  try {
    await waitForRecords(stack, erin.token, true, 2);
    second.release();
    expect(await second.answer).toBe(200);
    await waitForRecords(stack, erin.token, false, 2);
  } finally {
    second.end();
  }

  await references.getByRole('link', { name: JUDGE_LINK }).click();
  await page.waitForURL((url) => url.pathname === logsPath(orgC.id) && url.searchParams.get('calls') === 'system');
  // The link holds the range, the choice of calls and the request ID. No person and no key.
  expect([...new URL(page.url()).searchParams.keys()].sort()).toEqual(['calls', 'from', 'range', 'request', 'to']);
  await expect(logRows(page)).toHaveCount(1);
  await expect(firstRecord(page)).toHaveAttribute('href', `${logsPath(orgC.id)}/${judged}`);
  await page.goto(stack.url(`${logsPath(orgC.id)}?calls=system`));
  await expect(logRows(page)).toHaveCount(2);
  // With both kinds of call, a mark names each system call.
  await page.goto(stack.url(`${logsPath(orgC.id)}?calls=all`));
  await expect(logRows(page)).toHaveCount(4);
  await expect(logRows(page).filter({ hasText: 'Tool policy judge' }).getByText('system', { exact: true })).toHaveCount(2);

  // The list of the user calls holds no judge call, and says so.
  await page.goto(stack.url(logsPath(orgC.id)));
  await expect(logRows(page)).toHaveCount(2);
  await expect(logRows(page).filter({ hasText: 'Tool policy judge' })).toHaveCount(0);
  await page.getByRole('link', { name: 'System calls are not included.' }).click();
  await expect(logRows(page).filter({ hasText: 'Tool policy judge' })).toHaveCount(2);

  // A system call has no price. It is not $0.00.
  await page.goto(stack.url(`/gateway/orgs/${orgC.id}/spend?calls=system`));
  const model = page.getByRole('region', { name: 'By model' }).getByRole('row').filter({ hasText: 'e2e-judge' });
  await expect(model.getByRole('cell', { name: 'No price', exact: true })).toBeVisible();
  await expect(page.getByRole('link', { name: 'Show the requests with no price' })).toBeVisible();
  await expect(page.getByText('$0.00')).toHaveCount(0);
});

test('R71: a member does not see the judge call (SMA-1174)', async ({ page, stack }) => {
  const { orgC, erin, frank } = stack.seed;
  const judge = await stack.withJudge();
  const beforeSystem = (await idsOf(stack, erin.token, true)).length;
  const beforeUser = (await idsOf(stack, frank.token, false)).length;
  // The member makes the request whose tool call the judge checks.
  const call = judge.judgedCall(frank.token);
  try {
    call.release();
    expect(await call.answer).toBe(200);
  } finally {
    call.end();
  }
  const [judged] = await waitForRecords(stack, erin.token, true, beforeSystem + 1);
  const [own] = await waitForRecords(stack, frank.token, false, beforeUser + 1);

  // The administrator reads the judge record, and the member does not.
  const probe = { baseUrl: stack.gatewayGrpcUrl, caCertPem: stack.tls.caCert, scopePrn: orgPrn(orgC.id), now: new Date(), id: judged ?? '' };
  expect(await probeUsageRecord({ ...probe, bearer: erin.token })).toEqual({ code: 'Ok', reason: null });
  expect(await probeUsageRecord({ ...probe, bearer: frank.token })).toEqual({ code: 'NotFound', reason: 'usage-record-not-found' });
  expect(await idsOf(stack, frank.token, true)).toEqual([]);

  await as(page, stack, 'frank', logsPath(orgC.id));
  // The control: the member sees their own request, and its record has no link to judge calls.
  await expect(logRows(page)).toHaveCount(beforeUser + 1);
  await firstRecord(page).click();
  await expect(page.locator('h1')).toHaveText('Request');
  await expect(page.getByRole('region', { name: 'References' })).toContainText(own ?? 'no record');
  await expect(page.getByRole('link', { name: JUDGE_LINK })).toHaveCount(0);

  // An empty list and no error.
  await page.goto(stack.url(`${logsPath(orgC.id)}?calls=system`));
  await expect(page.getByText('No requests in this period.')).toBeVisible();
  await expect(logRows(page)).toHaveCount(0);
  await expect(page.getByRole('heading', { name: 'Logs are not available' })).toHaveCount(0);

  const answers: string[] = [];
  for (const id of [judged ?? '', crypto.randomUUID()]) {
    const response = await page.goto(stack.url(`${logsPath(orgC.id)}/${id}`));
    expect(response?.status()).toBe(404);
    await expect(page.locator('h1')).toHaveText(NOT_FOUND);
    answers.push(await page.getByRole('main').innerText());
  }
  expect(answers[0]).toBe(answers[1]);
});
