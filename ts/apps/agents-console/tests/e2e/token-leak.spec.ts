// SPDX-License-Identifier: Apache-2.0
//
// ADR-0017: the browser never receives a token or the address of the agent host. The test collects every
// response of a signed-in session: HTML documents, RSC payloads (Flight), static chunks and redirects.
// No header and no body may hold a token of the fake IdP or an address of the fake agent host.
//
// The walk covers the operator pages too (inbox, event, approvals), by client navigation and by document
// load. The fake host holds private text there for the owner, and the page shows it, so these pages are the
// ones where a token could end up next to agent text. It also covers the setup of an agent (SMA-1001): the
// create page, the Bind inbox dialog and their three actions. It covers an external agent (SMA-1041): the
// register page, the agent page and two actions.
//
// The second test is the positive control. It walks the same pages with the same needles, and the fake
// host puts the needles into the instructions of an agent. The scan must find them in the HTML document
// AND in the Flight payload. Without it, a scan that searches nothing also passes the first test.
import type { Page } from '@playwright/test';
import { describeUnread } from '@paigasus/console-core/testing';
import { holding } from './support/leak';
import { signIn, waitForHydration } from './support/login';
import { QUIESCE_TIMEOUT_MS, scanned, startResponseScan, type Seen } from '@paigasus/console-core/testing/playwright';
import { expect, test, type Harness } from './support/harness';
import { INBOX_A_AGENT_NAME } from './support/ops-world';
import { AGENTS_PATH, APPROVALS_TAB_PATH, EVENT_PATH, INBOX_A_PATH, INBOXES_PATH, MEMORY_TAB_PATH, openFromMenu, ORG_APPROVALS_PATH, TIMERS_TAB_PATH } from './support/ops-page';
import { AGENT_COUNT, agentId, agentName, EXTERNAL_AGENT_ID, NEW_AGENT_ID, NEW_EXTERNAL_AGENT_ID, ORG_ID, ORG_NAME, UNKNOWN_AGENT_ID } from './support/world';

const ORG_PATH = `/agents/orgs/${ORG_ID}`;
/** One open approval to decide, and a replay that ends after one read. */
const OPS = { existingApproval: true, pendingReads: 1 } as const;

const AGENT_PATH = `${ORG_PATH}/agents/${agentId(AGENT_COUNT)}`;
const NEW_PATH = `${ORG_PATH}/agents/new`;
const EXTERNAL_PATH = `${ORG_PATH}/agents/external/${NEW_EXTERNAL_AGENT_ID}`;
const NEW_EXTERNAL_PATH = `${ORG_PATH}/agents/external/new`;

/** The two addresses of the fake agent host as `<host>:<port>`, so a needle also matches with no scheme. */
function hostAddresses(harness: Harness): string[] {
  return [harness.agents.grpcUrl, harness.agentsHttp.url].map((url) => new URL(url).host);
}

const isHtml = (response: Seen): boolean => response.contentType.startsWith('text/html');
const isFlight = (response: Seen): boolean => response.contentType.startsWith('text/x-component');

/**
 * Walks the flows of this zone and returns every response with the tokens of the session. `afterSignIn`
 * runs between the login and the first page of an organization.
 */
async function scanFlows(page: Page, harness: Harness, afterSignIn: (accessToken: string) => void = () => undefined): Promise<{ readonly seen: readonly Seen[]; readonly tokens: readonly string[] }> {
  // Every response of this origin is read: the documents, the RSC GETs, the static files and the POST of each
  // Server Action (the replay, the progress ask and the decision).
  const scan = await startResponseScan(page, (url) => url.origin === harness.origin);
  // Before a full navigation: the bodies of the old document must be read first (see `settle`).
  const settled = async (): Promise<void> => {
    expect(await scan.settle(), 'the page did not go quiet before a full navigation').toBe(true);
  };
  const issuedBefore = harness.idp.issued.length;
  const idTokensBefore = harness.idp.idTokens.length;

  const { accessToken } = await signIn(page, harness, '/agents/overview');
  afterSignIn(accessToken);
  // Client navigations: each one is a Flight payload.
  await page.getByTestId('your-organizations').getByRole('link', { name: ORG_NAME }).click();
  await page.waitForURL(harness.url(ORG_PATH));
  await openFromMenu(page, 'Agents');
  await page.waitForURL(harness.url(AGENTS_PATH));
  await page.getByRole('navigation', { name: 'Agents pages' }).getByRole('link', { name: 'Next' }).click();
  await page.waitForURL((url) => url.searchParams.has('pageToken'));
  // The agent table only, so the click cannot take another link with the name of the agent.
  await page
    .getByTestId('agent-table')
    .getByRole('link', { name: agentName(AGENT_COUNT) })
    .click();
  await page.waitForURL(harness.url(AGENT_PATH));
  await expect(page.getByTestId('agent-instructions')).toBeVisible();
  // The operator pages by client navigation: org -> inbox -> event -> inbox -> approvals tab -> org -> inboxes -> approvals.
  await settled();
  await page.goto(harness.url(ORG_PATH));
  await waitForHydration(page);
  await page.getByTestId('attention-table').getByRole('link', { name: INBOX_A_AGENT_NAME }).click();
  await page.waitForURL(harness.url(INBOX_A_PATH));
  await page.getByTestId('event-table').getByRole('link').first().click();
  await expect(page.getByTestId('event-page')).toBeVisible();
  await page.getByRole('link', { name: 'Back to the inbox' }).click();
  await page.getByTestId('tab-approvals').click();
  await expect(page.getByTestId('pending-approval')).toHaveCount(1);
  // The Timers tab by a click.
  await page.getByTestId('tab-timers').click();
  await expect(page.getByTestId('timer-row').first()).toBeVisible();
  // The Memory tab by a click, and one memory action: the open of a file.
  await page.getByTestId('tab-memory').click();
  await expect(page.getByTestId('memory-file').first()).toBeVisible();
  await page.getByTestId('memory-open').first().click();
  await expect(page.getByTestId('memory-textarea')).toBeVisible();
  await page.getByRole('link', { name: ORG_NAME }).first().click();
  // The side menu is on each page. Without this wait, the next click can replace the navigation.
  await expect(page.getByTestId('org-page')).toBeVisible();
  await openFromMenu(page, 'Inboxes');
  // The organization page has an attention table too, so the locator names the Inboxes page.
  await expect(page.getByTestId('inbox-list').getByTestId('attention-table')).toBeVisible();
  await openFromMenu(page, 'Approvals');
  await expect(page.getByTestId('approvals-page')).toBeVisible();
  // Three Server Actions, for their answers: a decision, a replay and the asks of the progress.
  await page.getByRole('button', { name: 'Approve' }).first().click();
  await expect.poll(() => harness.agents.operatorCalls.filter((call) => call.method === 'DecidePendingApproval').length).toBe(1);
  // The outcome is the positive sign that the action answered. A count of zero alone also holds before the answer.
  await expect(page.getByTestId('approval-outcome')).toBeVisible();
  await expect(page.getByTestId('approval-failure')).toHaveCount(0);
  await settled();
  await page.goto(harness.url(EVENT_PATH));
  await waitForHydration(page);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  await expect(page.getByTestId('replay-progress')).toHaveAttribute('data-kind', 'done', { timeout: 30_000 });
  // The setup of an agent: the create page by client navigation, the create action, then the list and the
  // bind actions of the dialog on the new agent.
  await settled();
  await page.goto(harness.url(AGENTS_PATH));
  await waitForHydration(page);
  await page.getByRole('link', { name: 'Create agent' }).click();
  await page.waitForURL(harness.url(NEW_PATH));
  await page.getByLabel('Name').fill('Leak scan agent');
  await page.getByLabel('Instructions').fill('Answer.');
  await page.getByRole('button', { name: 'Create agent' }).click();
  await page.waitForURL(harness.url(`${ORG_PATH}/agents/${NEW_AGENT_ID}`));
  await page.getByTestId('bind-inbox').click();
  await expect(page.getByRole('combobox', { name: 'Service account' })).toBeVisible();
  await page.getByRole('button', { name: 'Continue' }).click();
  await page.getByTestId('bind-inbox-confirm').getByRole('button', { name: 'Bind inbox' }).click();
  await expect(page.getByTestId('bind-inbox-message')).toContainText('The inbox is bound.');
  expect(harness.agents.registryCalls.filter((call) => call.method === 'CreateAgent' || call.method === 'CreateInbox').map((call) => call.method)).toEqual(['CreateAgent', 'CreateInbox']);
  // An external agent: the register page by client navigation, the register action, then a disable.
  await settled();
  await page.goto(harness.url(AGENTS_PATH));
  await waitForHydration(page);
  await page.getByRole('link', { name: 'Register external agent' }).click();
  await page.waitForURL(harness.url(NEW_EXTERNAL_PATH));
  await page.getByLabel('Label').fill('leak-scan');
  await page.getByLabel('URL').fill('https://leak-scan.example.com/run');
  await page.getByRole('button', { name: 'Register agent' }).click();
  await page.waitForURL(harness.url(EXTERNAL_PATH));
  await page.getByTestId('external-agent-disable').click();
  await page.getByRole('alertdialog').getByRole('button', { name: 'Disable' }).click();
  await expect(page.getByTestId('toast-region')).toContainText('The agent is disabled.');
  await expect(page.getByTestId('external-agent-state')).toHaveText('Disabled');
  await settled();
  // Document navigations: the same pages as HTML, and the 403 view.
  for (const path of [
    ORG_PATH,
    AGENTS_PATH,
    INBOXES_PATH,
    AGENT_PATH,
    NEW_PATH,
    NEW_EXTERNAL_PATH,
    EXTERNAL_PATH,
    `${ORG_PATH}/agents/external/${EXTERNAL_AGENT_ID}/edit`,
    `${ORG_PATH}/agents/${UNKNOWN_AGENT_ID}`,
    INBOX_A_PATH,
    APPROVALS_TAB_PATH,
    TIMERS_TAB_PATH,
    MEMORY_TAB_PATH,
    EVENT_PATH,
    ORG_APPROVALS_PATH,
  ]) {
    await page.goto(harness.url(path));
    await waitForHydration(page);
  }

  const { seen, quiesced } = await scan.finish();
  expect(quiesced, `the response stream did not go quiet within ${String(QUIESCE_TIMEOUT_MS)} ms, so the scan can miss responses`).toBe(true);
  // The bearer that the agent host got is one of the needles.
  expect(harness.agents.registryCalls.at(-1)?.authorization).toBe(`Bearer ${accessToken}`);
  const tokens = [...harness.idp.issued.slice(issuedBefore).flatMap((issued) => [issued.accessToken, issued.refreshToken]), ...harness.idp.idTokens.slice(idTokensBefore)];
  expect(tokens).toContain(accessToken);
  // The answers of the Server Actions are in the scan, with a body each.
  expect(seen.filter((response) => response.action && response.method === 'POST' && response.buffered && scanned(response)).length, 'no Server Action answer was scanned').toBeGreaterThanOrEqual(8);
  expect(tokens.length).toBeGreaterThanOrEqual(3);
  for (const token of tokens) expect(token.length).toBeGreaterThanOrEqual(16);

  // Every response that can have a body was read, except a redirect and the one measured prefetch class.
  expect(seen.filter((response) => response.expectsBody && !response.bodyRead && !response.prefetchRsc && !response.redirect).map(describeUnread)).toEqual([]);
  // Each kind of response is in the scan with a body that is not empty.
  expect(
    seen.some((response) => isHtml(response) && scanned(response)),
    'the scan read no HTML document with a body',
  ).toBe(true);
  for (const path of [ORG_PATH, AGENTS_PATH, INBOXES_PATH, AGENT_PATH, NEW_PATH, NEW_EXTERNAL_PATH, EXTERNAL_PATH, INBOX_A_PATH, EVENT_PATH, ORG_APPROVALS_PATH]) {
    const flight = seen.filter((response) => isFlight(response) && new URL(response.url).pathname === path);
    expect(
      flight.some((response) => response.buffered && scanned(response)),
      `no Flight payload of ${path} was scanned`,
    ).toBe(true);
  }
  expect(
    seen.some((response) => new URL(response.url).pathname.startsWith('/agents/_next/static/') && response.contentType.includes('javascript') && scanned(response)),
    'the scan read no static JavaScript asset with a body',
  ).toBe(true);
  console.log(
    `leak scan: ${String(seen.length)} responses, ${String(seen.filter(scanned).length)} scanned, ${String(seen.filter((response) => isFlight(response) && scanned(response)).length)} Flight, ${String(seen.filter((response) => response.redirect).length)} redirects`,
  );
  return { seen, tokens };
}

test('no response holds a token or the address of the agent host (ADR-0017)', async ({ page, harness }) => {
  harness.useWorld({ ops: OPS });
  const { seen, tokens } = await scanFlows(page, harness);

  const leaks = [...tokens, ...hostAddresses(harness)].flatMap((needle) => holding(seen, needle).map((response) => `${response.method} ${response.url}`));
  expect(leaks).toEqual([]);
});

test('the scan finds a token and the address of the agent host that a page shows (positive control)', async ({ page, harness }) => {
  let planted: string[] = [];
  const { seen } = await scanFlows(page, harness, (accessToken) => {
    planted = [accessToken, ...hostAddresses(harness)];
    // The instructions of an agent, and the subject, the last error and the approval prompt of the operator pages.
    harness.useWorld({ instructions: planted.join(' '), ops: { ...OPS, plant: planted.join(' ') } });
  });

  expect(planted).toHaveLength(3);
  for (const needle of planted) {
    const found = holding(seen, needle);
    expect(found.some(isHtml), 'the scan did not find the planted text in an HTML document').toBe(true);
    expect(found.some(isFlight), 'the scan did not find the planted text in a Flight payload').toBe(true);
    // Only the pages that show the planted text: the agent page, and the pages of the event and the approvals.
    const paths = [...new Set(found.map((response) => new URL(response.url).pathname))].sort();
    expect(paths).toEqual([AGENT_PATH, EVENT_PATH, INBOX_A_PATH, ORG_APPROVALS_PATH].sort());
    // Each of those pages has the text in an HTML document AND in a Flight payload.
    for (const path of paths) {
      const here = found.filter((response) => new URL(response.url).pathname === path);
      expect(here.some(isHtml), `${path}: not in an HTML document`).toBe(true);
      expect(here.some(isFlight), `${path}: not in a Flight payload`).toBe(true);
    }
  }
});
