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
// register page, the agent page and its actions. It covers the call page (SMA-1069) with the answers of its
// route: a stream, an error before the stream and an answer with no session. It covers the access card (SMA-1073)
// with its three actions.
//
// The walk also gives a credential to an external agent (SMA-1045): at the registration, then a refused
// value, a replacement, a new URL in the edit form and a removal. The third test searches for each of these
// values. It reads each response, each URL, the console, the browser storage, the page, the input fields and
// the server log.
//
// The last test is the positive control. It walks the same pages with the same needles, and the fake
// host puts the needles into the instructions of an agent. The scan must find them in the HTML document
// AND in the Flight payload. Without it, a scan that searches nothing also passes the first test. It also
// puts a credential into the places of the browser, so the search of the third test reads each of them.
import { inspect } from 'node:util';
import type { Page } from '@playwright/test';
import { describeUnread } from '@paigasus/console-core/testing';
import { holding, holdingBy, variants } from './support/leak';
import { signIn, waitForHydration } from './support/login';
import { QUIESCE_TIMEOUT_MS, scanned, startResponseScan, type Seen } from '@paigasus/console-core/testing/playwright';
import { callTool, FINISHED, gatewayError, RAW_GATEWAY_TEXT, say, sse, STARTED, toolResult } from '../support/fake-agent-gateway';
import { expect, test, type Harness } from './support/harness';
import { INBOX_A_AGENT_NAME } from './support/ops-world';
import { AGENTS_PATH, APPROVALS_TAB_PATH, EVENT_PATH, INBOX_A_PATH, INBOXES_PATH, MEMORY_TAB_PATH, openFromMenu, ORG_APPROVALS_PATH, TIMERS_TAB_PATH } from './support/ops-page';
import {
  AGENT_COUNT,
  AGENT_CREDENTIAL_CANARIES,
  agentId,
  agentName,
  ANN,
  EXTERNAL_AGENT_ID,
  EXTERNAL_AGENT_URL,
  NEW_AGENT_ID,
  NEW_EXTERNAL_AGENT_ID,
  ORG_ID,
  ORG_NAME,
  UNKNOWN_AGENT_ID,
} from './support/world';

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

const CALL_PATH = `${ORG_PATH}/agents/external/${EXTERNAL_AGENT_ID}/call`;
const RUN_PATH = '/agents/api/agent-run';

/**
 * The needles of the call page: the address of the gateway, and the host and the path of the agent. The
 * agent page shows the address of the agent to an admin by design, so these needles apply to the call page
 * and its route only.
 */
function callNeedles(harness: Harness): string[] {
  const agent = new URL(EXTERNAL_AGENT_URL);
  return [new URL(harness.gateway.url).host, agent.host, agent.pathname, RAW_GATEWAY_TEXT];
}
const isCall = (response: Seen): boolean => [CALL_PATH, RUN_PATH].includes(new URL(response.url).pathname);

/**
 * Sends one text, and returns the answer of the route as the browser got it. The scan cannot read this
 * answer from the page: the page can cancel its reader after the terminal event. So the route handler of
 * Playwright reads the whole body, and then gives it to the page.
 */
async function callAgent(page: Page, text: string): Promise<{ readonly status: number; readonly text: string }> {
  let answer: { status: number; text: string } | null = null;
  const isRun = (url: URL): boolean => url.pathname === RUN_PATH;
  await page.route(isRun, async (route) => {
    const response = await route.fetch();
    const body = await response.text();
    answer = { status: response.status(), text: `${JSON.stringify(response.headersArray())}\n${body}` };
    await route.fulfill({ response, body });
  });
  await page.getByLabel('Message', { exact: true }).fill(text);
  await page.getByRole('button', { name: 'Send' }).click();
  await expect(page.getByTestId('call-run').last()).not.toHaveAttribute('data-end', 'running');
  await expect(page.getByTestId('call-run').last().getByTestId('question-text')).toHaveText(text);
  await page.unroute(isRun);
  if (answer === null) throw new Error(`no answer of ${RUN_PATH} was read`);
  return answer;
}

const isHtml = (response: Seen): boolean => response.contentType.startsWith('text/html');
const isFlight = (response: Seen): boolean => response.contentType.startsWith('text/x-component');

/** The URL that the edit form gives to the registered agent. */
const MOVED_URL = 'https://leak-scan.example.com/moved';
const CANARIES: readonly string[] = Object.values(AGENT_CREDENTIAL_CANARIES);
/** Between the name of a place and its text, in one entry of `browser`. */
const PLACE_END = ' => ';

/**
 * What the browser holds now, one entry for each place. An entry is `<step>: <place> => <text>`, so a
 * failure can name the place.
 */
async function browserTexts(page: Page, step: string): Promise<string[]> {
  const held = await page.evaluate(() => ({
    storage: [
      ['localStorage', JSON.stringify(localStorage)],
      ['sessionStorage', JSON.stringify(sessionStorage)],
      ['history.state', JSON.stringify(history.state)],
      ['document.cookie', document.cookie],
    ],
    inputs: Array.from(document.querySelectorAll('input'), (input) => ['input value', input.value]),
  }));
  const places = [['page.content()', await page.content()], ['page.url()', page.url()], ...held.storage, ...held.inputs];
  return places.map(([place, text]) => `${step}: ${String(place)}${PLACE_END}${String(text)}`);
}

/** The places of `browser` that hold `needle` in any of its forms. */
function placesHolding(browser: readonly string[], needle: string): string[] {
  const all = variants(needle);
  return browser.flatMap((entry) => {
    const end = entry.indexOf(PLACE_END);
    const text = entry.slice(end + PLACE_END.length);
    return all.some((candidate) => text.includes(candidate)) ? [entry.slice(0, end)] : [];
  });
}

type Scan = {
  readonly seen: readonly Seen[];
  readonly tokens: readonly string[];
  /** Each request URL, each console text, and what the browser held after each credential step. */
  readonly browser: readonly string[];
  /** The body of each POST that the browser sent. It holds the credential by design, so no search for a leak reads it. */
  readonly posted: readonly string[];
};

/**
 * Walks the flows of this zone and returns every response with the tokens of the session. `afterSignIn`
 * runs between the login and the first page of an organization.
 */
async function scanFlows(page: Page, harness: Harness, afterSignIn: (accessToken: string) => void | Promise<void> = () => undefined): Promise<Scan> {
  const browser: string[] = [];
  const posted: string[] = [];
  const addUrl = (place: string, url: string): void => {
    browser.push(`${place}${PLACE_END}${url}`);
    // A query can write a value in one more form. So the decoded values are searched too.
    for (const value of new URL(url).searchParams.values()) browser.push(`${place} query${PLACE_END}${value}`);
  };
  page.on('request', (request) => {
    addUrl('request URL', request.url());
    const body = request.postData();
    if (body !== null) posted.push(body);
  });
  // Each URL of the page, also one that the History API wrote. The router can replace it again before a read.
  page.on('framenavigated', (frame) => {
    addUrl('page URL', frame.url());
  });
  page.on('console', (message) => {
    browser.push(`console${PLACE_END}${message.text()}`);
  });
  page.on('pageerror', (error) => {
    browser.push(`page error${PLACE_END}${error.message}\n${error.stack ?? ''}`);
  });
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
  await afterSignIn(accessToken);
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
  // Not getByLabel('Credential'): the card of the agent page has that name too.
  const credential = page.locator('#external-agent-credential');
  await credential.fill(AGENT_CREDENTIAL_CANARIES.registered);
  await page.getByRole('button', { name: 'Register agent' }).click();
  await page.waitForURL(harness.url(EXTERNAL_PATH));
  await expect(page.getByTestId('external-agent-credential-state')).toHaveText('Set');
  await settled();
  browser.push(...(await browserTexts(page, 'after the registration')));
  await page.getByTestId('external-agent-disable').click();
  await page.getByRole('alertdialog').getByRole('button', { name: 'Disable' }).click();
  await expect(page.getByTestId('toast-region')).toContainText('The agent is disabled.');
  await expect(page.getByTestId('external-agent-state')).toHaveText('Disabled');
  await settled();
  // The credential of the agent (SMA-1045): a value that the console refuses, then a replacement, then a
  // new URL with a new credential in the edit form, then a removal. Each read of the browser comes after the
  // result. A copy of the value could be there then.
  const dialog = page.getByTestId('external-credential-confirm');
  /** Fills the field of the open dialog and sends it. */
  const sendCredential = async (value: string): Promise<void> => {
    await credential.fill(value);
    // The read of the input fields sees this field. So an empty result after the submit is a real one.
    expect(placesHolding(await browserTexts(page, 'filled'), value)).toContain('filled: input value');
    await dialog.getByRole('button', { name: 'Replace credential', exact: true }).click();
  };
  await page.getByTestId('external-credential-set').click();
  await sendCredential(AGENT_CREDENTIAL_CANARIES.refused);
  await expect(credential).toHaveAttribute('aria-invalid', 'true');
  await settled();
  browser.push(...(await browserTexts(page, 'after the refused value')));
  await sendCredential(AGENT_CREDENTIAL_CANARIES.replaced);
  await expect(dialog).toHaveCount(0);
  await expect(page.getByTestId('toast-region')).toContainText('The credential is replaced.');
  await settled();
  browser.push(...(await browserTexts(page, 'after the replacement')));
  // The edit form: a new URL needs a decision about the stored credential.
  await page.getByRole('link', { name: 'Edit' }).click();
  await page.waitForURL(harness.url(`${EXTERNAL_PATH}/edit`));
  await page.getByLabel('URL').fill(MOVED_URL);
  await page.getByRole('radio', { name: 'Enter a new credential' }).check();
  await credential.fill(AGENT_CREDENTIAL_CANARIES.moved);
  expect(placesHolding(await browserTexts(page, 'filled'), AGENT_CREDENTIAL_CANARIES.moved)).toContain('filled: input value');
  await page.getByRole('button', { name: 'Save changes' }).click();
  await page.waitForURL(harness.url(EXTERNAL_PATH));
  await expect(page.getByTestId('toast-region')).toContainText('External agent saved.');
  await expect(page.getByTestId('external-agent-registration')).toContainText(MOVED_URL);
  await settled();
  browser.push(...(await browserTexts(page, 'after the edit')));
  await page.getByTestId('external-credential-remove').click();
  await dialog.getByRole('button', { name: 'Remove credential', exact: true }).click();
  await expect(page.getByTestId('toast-region')).toContainText('The credential is removed.');
  await expect(page.getByTestId('external-agent-credential-state')).toHaveText('Not set');
  await settled();
  browser.push(...(await browserTexts(page, 'after the removal')));
  // Who can call the agent (SMA-1073): a search, a grant and a removal.
  const access = page.getByTestId('access-confirm');
  await page.getByTestId('access-give').click();
  await access.getByRole('combobox').fill('ann');
  await page.getByRole('option', { name: ANN.displayName }).click();
  await access.getByRole('button', { name: 'Give access' }).click();
  await expect(page.getByTestId('access-row')).toHaveCount(1);
  await page.getByTestId('access-remove').click();
  await access.getByRole('button', { name: 'Remove access' }).click();
  await expect(page.getByTestId('access-row')).toHaveCount(0);
  await settled();
  // The check of the log line after the loop reads only the output from here. The output is that of the worker,
  // so it also holds the lines of earlier steps and of earlier tests.
  const outputBefore = harness.serverOutput().length;
  // Document navigations: the same pages as HTML, and the 403 view.
  for (const path of [
    ORG_PATH,
    AGENTS_PATH,
    INBOXES_PATH,
    AGENT_PATH,
    NEW_PATH,
    NEW_EXTERNAL_PATH,
    EXTERNAL_PATH,
    CALL_PATH,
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
    await settled();
  }
  // The log line of the agent that the host does not know. The walk visits it after each credential step.
  await expect.poll(() => harness.serverOutput().slice(outputBefore)).toMatch(/"event":"agents\.call_failed","fields":\{"method":"GetAgent"/);
  browser.push(...(await browserTexts(page, 'at the end')));

  const { seen, quiesced } = await scan.finish();
  expect(quiesced, `the response stream did not go quiet within ${String(QUIESCE_TIMEOUT_MS)} ms, so the scan can miss responses`).toBe(true);
  // The bearer that the agent host got is one of the needles.
  expect(harness.agents.registryCalls.at(-1)?.authorization).toBe(`Bearer ${accessToken}`);
  const tokens = [...harness.idp.issued.slice(issuedBefore).flatMap((issued) => [issued.accessToken, issued.refreshToken]), ...harness.idp.idTokens.slice(idTokensBefore)];
  expect(tokens).toContain(accessToken);
  // The answers of the Server Actions are in the scan, with a body each.
  expect(seen.filter((response) => response.action && response.method === 'POST' && response.buffered && scanned(response)).length, 'no Server Action answer was scanned').toBeGreaterThanOrEqual(12);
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
  return { seen, tokens, browser, posted };
}

test('no response holds a token or the address of the agent host (ADR-0017)', async ({ page, harness }) => {
  harness.useWorld({ ops: OPS });
  const { seen, tokens } = await scanFlows(page, harness);

  const leaks = [...tokens, ...hostAddresses(harness)].flatMap((needle) => holding(seen, needle).map((response) => `${response.method} ${response.url}`));
  expect(leaks).toEqual([]);
  const callPage = seen.filter(isCall);
  expect(callPage.some((response) => isHtml(response) && scanned(response))).toBe(true);
  expect(callNeedles(harness).flatMap((needle) => holding(callPage, needle).map((response) => response.url))).toEqual([]);
});

test('no answer of the call route holds a token, an address or a text of the gateway (SMA-1069)', async ({ page, harness }) => {
  harness.gateway.setAnswer({ kind: 'stream', steps: [sse(STARTED), say('m1', 'Checking.'), callTool('t1', 'lookup', '{}'), toolResult('t1', 'found'), sse(FINISHED)] });
  const { accessToken, refreshToken } = await signIn(page, harness, CALL_PATH);
  await waitForHydration(page);
  const stream = await callAgent(page, 'first');
  harness.gateway.setAnswer(gatewayError(404, 'agent-not-found'));
  const refused = await callAgent(page, 'second');
  harness.gateway.setAnswer({ kind: 'error', status: 500, body: `<html>${RAW_GATEWAY_TEXT} ${EXTERNAL_AGENT_URL}</html>` });
  const broken = await callAgent(page, 'third');
  // The gateway got the token. So the needle is the real one, and the answers are the ones of a real call.
  expect(harness.gateway.runs.map((run) => run.headers.authorization)).toEqual(Array(3).fill(`Bearer ${accessToken}`));
  await page.context().clearCookies();
  const noSession = await callAgent(page, 'fourth');

  expect([stream, refused, broken, noSession].map((answer) => answer.status)).toEqual([200, 404, 500, 401]);
  expect(stream.text).toContain('RUN_FINISHED');
  for (const needle of [accessToken, refreshToken, ...hostAddresses(harness), ...callNeedles(harness)]) {
    expect(needle.length).toBeGreaterThanOrEqual(8);
    for (const answer of [stream, refused, broken, noSession]) expect(answer.text).not.toContain(needle);
  }
  for (const needle of [accessToken, refreshToken]) expect(harness.serverOutput()).not.toContain(needle);

  // The positive control of this read: an agent that writes the needles into its text. The relay does not
  // change the text of an agent, so the read must find each needle.
  await signIn(page, harness, CALL_PATH);
  await waitForHydration(page);
  const planted = [accessToken, ...callNeedles(harness)];
  harness.gateway.setAnswer({ kind: 'stream', steps: [say('m1', planted.join(' ')), sse(FINISHED)] });
  const found = await callAgent(page, 'fifth');
  for (const needle of planted) expect(found.text).toContain(needle);
});

test('no response, URL, storage or log holds the credential of an agent (SMA-1045)', async ({ page, harness }) => {
  harness.useWorld({ ops: OPS });
  const { seen, browser, posted } = await scanFlows(page, harness);
  const log = harness.serverOutput().split('\n');

  const leaks = CANARIES.flatMap((canary) => [
    ...holdingBy(seen, canary).map(({ response, variant }) => `response: ${response.method} ${response.url} holds ${variant}`),
    ...placesHolding(browser, canary).map((place) => `browser: ${place} holds ${canary}`),
    // The whole output, and not line by line only, so a form that has a line end is found too.
    ...(variants(canary).some((variant) => harness.serverOutput().includes(variant))
      ? [`server log: line ${String(log.findIndex((line) => variants(canary).some((variant) => line.includes(variant))) + 1)} holds ${canary}`]
      : []),
  ]);
  expect(leaks).toEqual([]);

  // The searches read something. The answer of the registration and of each credential action is in the
  // scan, and each kind of browser text is in `browser`.
  const answers = (path: string): number => seen.filter((response) => response.action && response.method === 'POST' && new URL(response.url).pathname === path && scanned(response)).length;
  expect(answers(NEW_EXTERNAL_PATH)).toBeGreaterThanOrEqual(1);
  // The disable, the refused value, the replacement and the removal.
  expect(answers(EXTERNAL_PATH)).toBeGreaterThanOrEqual(4);
  expect(answers(`${EXTERNAL_PATH}/edit`)).toBeGreaterThanOrEqual(1);
  for (const step of ['after the registration', 'after the refused value', 'after the replacement', 'after the edit', 'after the removal', 'at the end']) {
    expect(browser.some((entry) => entry.startsWith(`${step}: page.content()`) && entry.includes('<html'))).toBe(true);
  }
  expect(browser.some((entry) => entry.startsWith('request URL') && entry.includes(EXTERNAL_PATH))).toBe(true);
  expect(browser.some((entry) => entry.startsWith('after the refused value: input value'))).toBe(true);

  // The proof that the values were sent. The browser sent the refused value to the console, and the console
  // did not send it to the host.
  for (const canary of CANARIES) {
    expect(
      posted.some((body) => variants(canary).some((variant) => body.includes(variant))),
      `the browser did not send ${canary}`,
    ).toBe(true);
  }
  const bearers = (method: string): unknown[] =>
    harness.agents.externalCalls.filter((call) => call.method === method).map((call) => (call.request as { credential?: { bearer: string } }).credential?.bearer);
  expect(bearers('RegisterExternalAgent')).toEqual([AGENT_CREDENTIAL_CANARIES.registered]);
  expect(bearers('SetExternalAgentCredential')).toEqual([AGENT_CREDENTIAL_CANARIES.replaced]);
  const updates = harness.agents.externalCalls.filter((call) => call.method === 'UpdateExternalAgent').map((call) => call.request);
  expect(updates).toMatchObject([{ url: MOVED_URL, credentialChange: { case: 'newCredential', value: { bearer: AGENT_CREDENTIAL_CANARIES.moved } } }]);
  expect(inspect(harness.agents.externalCalls, { depth: null, maxArrayLength: null, maxStringLength: null })).not.toContain(AGENT_CREDENTIAL_CANARIES.refused);
});

test('the scan finds a token and the address of the agent host that a page shows (positive control)', async ({ page, harness }) => {
  let planted: string[] = [];
  const { seen, browser } = await scanFlows(page, harness, async (accessToken) => {
    planted = [accessToken, ...hostAddresses(harness), AGENT_CREDENTIAL_CANARIES.registered];
    // A credential in the storage and in the console: the search of the browser texts must find it.
    await page.evaluate((value) => {
      sessionStorage.setItem('leak-scan-control', value);
      console.log(value);
    }, AGENT_CREDENTIAL_CANARIES.replaced);
    // The instructions of an agent, and the subject, the last error and the approval prompt of the operator pages.
    harness.useWorld({ instructions: planted.join(' '), ops: { ...OPS, plant: planted.join(' ') } });
  });

  const inBrowser = placesHolding(browser, AGENT_CREDENTIAL_CANARIES.replaced);
  expect(inBrowser).toContain('console');
  expect(inBrowser).toContain('after the removal: sessionStorage');
  // The page and an input field. `page.content()` writes a text node in another form than a response does.
  await page.evaluate((value) => {
    const text = document.createElement('p');
    text.textContent = value;
    const input = document.createElement('input');
    input.value = value;
    document.body.append(text, input);
    // A raw value in the URL, with no `encodeURIComponent`: the URL parser keeps the `&`.
    history.replaceState(history.state, '', `?x=${value}`);
  }, AGENT_CREDENTIAL_CANARIES.replaced);
  await page.waitForURL((url) => url.searchParams.has('x'));
  const now = placesHolding(await browserTexts(page, 'planted'), AGENT_CREDENTIAL_CANARIES.replaced);
  expect(now).toContain('planted: page.content()');
  expect(now).toContain('planted: input value');
  expect(now).toContain('planted: page.url()');
  // The record of each URL change. The listener still writes into `browser`.
  expect(placesHolding(browser, AGENT_CREDENTIAL_CANARIES.replaced)).toContain('page URL');

  expect(planted).toHaveLength(4);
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
