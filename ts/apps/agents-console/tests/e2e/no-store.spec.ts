// SPDX-License-Identifier: Apache-2.0
//
// `Cache-Control: no-store` on each dynamic response of the zone (SMA-799 Task 12): an allow, the login
// redirect, the 403, the 404, a Server Action POST and an RSC navigation. proxy.ts sets the header, and
// Next can replace it on a dynamic page, so this test reads it on the REAL responses of a real browser.
// The probes keep the header of their own route, and a static file keeps its immutable cache. The stream of the
// call route (SMA-1069) has `no-cache, no-transform`, and each other answer of that route has `no-store`.
import type { Response } from '@playwright/test';
import { waitForHydration } from './support/hydration';
import { signIn } from './support/login';
import { gatewayError } from '../support/fake-agent-gateway';
import { expect, test } from './support/harness';
import { EVENT_PATH, MEMORY_TAB_PATH, openFromMenu, ORG_APPROVALS_PATH, ORG_PATH, TIMERS_TAB_PATH } from './support/ops-page';
import { TIMER_SCHEDULE_ID } from './support/ops-world';
import { EXTERNAL_AGENT_ID, ORG_ID } from './support/world';

const NO_STORE = 'no-store';
const RUN_PATH = '/agents/api/agent-run';

/**
 * The header holds the directive `no-store`. Next REPLACES the value of the proxy on some responses: for a
 * Server Action it writes `no-cache, no-store, max-age=0, must-revalidate`, which is stricter. So the test
 * reads the directive list, not the exact text.
 */
function expectNoStore(value: string | undefined, what: string): void {
  const directives = (value ?? '').split(',').map((part) => part.trim().toLowerCase());
  expect(directives, what).toContain(NO_STORE);
}

test('each dynamic response has Cache-Control: no-store, and the probes and static files keep their own', async ({ page, harness }) => {
  // A login redirect: no cookie yet. maxRedirects 0 stops at the first hop.
  const redirect = await page.request.get(harness.url('/agents/overview'), { maxRedirects: 0 });
  expect([302, 303, 307]).toContain(redirect.status());
  expectNoStore(redirect.headers()['cache-control'], 'the login redirect');

  // EVERY response of the zone from here on is collected, the sign-in included: the login redirect, the callback
  // and the redirect after it. The end of the test checks each one (see `expectEveryDynamicResponse`).
  const responses: Response[] = [];
  page.on('response', (response) => {
    if (response.url().startsWith(harness.origin)) responses.push(response);
  });
  await signIn(page, harness, ORG_PATH);
  expect(
    responses.some((response) => new URL(response.url()).pathname === '/agents/auth/callback'),
    'the sign-in made no callback request',
  ).toBe(true);

  // The allow response of a page, and the HTML of the document.
  const allow = await page.goto(harness.url(EVENT_PATH));
  expect(allow?.status()).toBe(200);
  expectNoStore(allow?.headers()['cache-control'], 'the allow response of a page');

  // A Server Action POST: the replay. Its request carries the `next-action` header.
  const action = page.waitForResponse((response) => response.request().method() === 'POST' && response.request().headers()['next-action'] !== undefined);
  await expect(page.getByTestId('replay-button')).toBeEnabled();
  await page.getByTestId('replay-button').click();
  await page.getByTestId('replay-confirm').click();
  const actionResponse = await action;
  expect(actionResponse.status()).toBe(200);
  expectNoStore(actionResponse.headers()['cache-control'], 'the Server Action POST');
  await expect(page.getByTestId('replay-progress')).toBeVisible();

  // The Memory tab (its document) and one memory action: the open of a file.
  const memoryPage = await page.goto(harness.url(MEMORY_TAB_PATH));
  expectNoStore(memoryPage?.headers()['cache-control'], 'the Memory tab');
  await waitForHydration(page);
  const memoryAction = page.waitForResponse((response) => response.request().method() === 'POST' && response.request().headers()['next-action'] !== undefined);
  await page.getByTestId('memory-open').first().click();
  expectNoStore((await memoryAction).headers()['cache-control'], 'the memory Server Action POST');
  await expect(page.getByTestId('memory-textarea')).toBeVisible();

  // The Timers tab (its document) and one timer action: the pause of the schedule.
  const timersPage = await page.goto(harness.url(TIMERS_TAB_PATH));
  expectNoStore(timersPage?.headers()['cache-control'], 'the Timers tab');
  await waitForHydration(page);
  const timerAction = page.waitForResponse((response) => response.request().method() === 'POST' && response.request().headers()['next-action'] !== undefined);
  await page.locator(`[data-testid="timer-row"][data-timer-id="${TIMER_SCHEDULE_ID}"]`).getByTestId('timer-pause').click();
  expectNoStore((await timerAction).headers()['cache-control'], 'the timer Server Action POST');
  await expect(page.getByTestId('timer-notice')).toContainText('The timer is paused.');

  // The create page of an agent (SMA-1001).
  const createPage = await page.goto(harness.url(`${ORG_PATH}/agents/new`));
  expect(createPage?.status()).toBe(200);
  await expect(page.getByTestId('create-agent-form')).toBeVisible();
  expectNoStore(createPage?.headers()['cache-control'], 'the create page');

  // An external agent (SMA-1041): the register page, the agent page, the edit page and one action.
  const externalPath = `${ORG_PATH}/agents/external/${EXTERNAL_AGENT_ID}`;
  for (const path of [`${ORG_PATH}/agents/external/new`, `${externalPath}/edit`, externalPath]) {
    const response = await page.goto(harness.url(path));
    expect(response?.status(), path).toBe(200);
    expectNoStore(response?.headers()['cache-control'], path);
  }
  // The call page (SMA-1069), and a stream of its route in the browser.
  const callPage = await page.goto(harness.url(`${externalPath}/call`));
  expect(callPage?.status()).toBe(200);
  expectNoStore(callPage?.headers()['cache-control'], 'the call page');
  await waitForHydration(page);
  const streamed = page.waitForResponse((response) => new URL(response.url()).pathname === RUN_PATH);
  await page.getByLabel('Message', { exact: true }).fill('hello');
  await page.getByRole('button', { name: 'Send' }).click();
  const stream = await streamed;
  expect(stream.headers()).toMatchObject({ 'content-type': 'text/event-stream', 'cache-control': 'no-cache, no-transform' });
  await expect(page.getByTestId('call-run')).toHaveAttribute('data-end', 'done');
  // The other answers of the route: a refusal of the gateway, a foreign Origin and a GET.
  harness.gateway.setAnswer(gatewayError(404, 'agent-not-found'));
  const data = { org: ORG_ID, agent: 'travel-planner', threadId: 't', runId: 'r', messages: [{ id: 'u', role: 'user', content: 'x' }] };
  for (const [origin, status] of [
    [harness.origin, 404],
    ['https://evil.test', 403],
  ] as const) {
    const refused = await page.request.post(harness.url(RUN_PATH), { data, headers: { origin } });
    expect(refused.status()).toBe(status);
    expectNoStore(refused.headers()['cache-control'], `the call route, ${String(status)}`);
  }
  const wrongMethod = await page.request.get(harness.url(RUN_PATH), { maxRedirects: 0 });
  expect(wrongMethod.status()).toBe(405);
  expectNoStore(wrongMethod.headers()['cache-control'], 'the call route, GET');

  await page.goto(harness.url(externalPath));
  await waitForHydration(page);
  await page.getByTestId('external-agent-disable').click();
  const externalAction = page.waitForResponse((response) => response.request().method() === 'POST' && response.request().headers()['next-action'] !== undefined);
  await page.getByRole('alertdialog').getByRole('button', { name: 'Disable' }).click();
  expectNoStore((await externalAction).headers()['cache-control'], 'the external agent Server Action POST');
  await expect(page.getByTestId('toast-region')).toContainText('The agent is disabled.');

  // The 403 (an unknown agent) and the 404 (a path that is no UUID).
  const forbidden = await page.goto(harness.url(`${ORG_PATH}/agents/0190a1f0-0000-7000-8000-00000000ffff`));
  expect(forbidden?.status()).toBe(403);
  expectNoStore(forbidden?.headers()['cache-control'], 'the 403');
  const missing = await page.goto(harness.url(`${ORG_PATH}/inboxes/not-a-uuid`));
  expect(missing?.status()).toBe(404);
  expectNoStore(missing?.headers()['cache-control'], 'the 404');

  // The error page: a host call that throws an unexpected error. The page is the error view of the console.
  harness.useWorld({
    agents: {
      getInboxEvent: () => {
        throw new Error('boom');
      },
    },
  });
  const broken = await page.goto(harness.url(EVENT_PATH));
  await expect(page.locator('main')).toContainText('Something went wrong');
  expectNoStore(broken?.headers()['cache-control'], 'the error page');
  // An answer with no event: the page answers with the 404 view. It is a second class of page that has no data.
  harness.useWorld({
    agents: {
      getInboxEvent: () => ({ event: undefined }),
    },
  });
  const thrown = await page.goto(harness.url(EVENT_PATH));
  expect(thrown?.status()).toBe(404);
  expectNoStore(thrown?.headers()['cache-control'], 'the 404 of an answer with no event');
  harness.useWorld();

  // An RSC navigation: a click on a link of the zone. Its Flight response has the header.
  await page.goto(harness.url(ORG_PATH));
  // A click before hydration is a document request, with no `rsc` header.
  await waitForHydration(page);
  const flightStart = responses.length;
  await openFromMenu(page, 'Approvals');
  await expect(page.getByTestId('approvals-page')).toBeVisible();
  expect(new URL(page.url()).pathname).toBe(ORG_APPROVALS_PATH);
  const flights = responses.slice(flightStart).filter((response) => response.request().method() === 'GET' && response.request().headers()['rsc'] === '1');
  expect(flights.length, 'the click made no RSC request').toBeGreaterThan(0);
  for (const flight of flights) expectNoStore(flight.headers()['cache-control'], flight.url());

  // The probes keep their own header, and a static file keeps the immutable cache.
  for (const probe of ['/agents/healthz', '/agents/readyz']) {
    const response = await page.request.get(harness.url(probe));
    expect(response.status()).toBe(200);
    // The route sets `no-store` itself (app/healthz/route.ts). The proxy leaves the probes alone, so the value is the route's own.
    expect(response.headers()['cache-control'], probe).toBe(NO_STORE);
  }
  const asset = responses.find((response) => new URL(response.url()).pathname.startsWith('/agents/_next/static/') && (response.headers()['content-type'] ?? '').includes('javascript'));
  expect(asset).toBeDefined();
  expect(asset?.headers()['cache-control']).toContain('immutable');

  expectEveryDynamicResponse(responses);
});

/**
 * Every response of the zone that is no static file and no probe has the directive. A response that the
 * list above did not name (a redirect after the login, a callback, a prefetch) is in this loop too. The one
 * exception is the stream of the call route, which has the exact value `no-cache, no-transform`.
 */
function expectEveryDynamicResponse(responses: readonly Response[]): void {
  const dynamic = responses.filter((response) => {
    const path = new URL(response.url()).pathname;
    return !path.startsWith('/agents/_next/static/') && path !== '/agents/healthz' && path !== '/agents/readyz' && path !== '/agents/favicon.ico';
  });
  expect(dynamic.length, 'no dynamic response was collected').toBeGreaterThan(10);
  const isStream = (response: Response): boolean => new URL(response.url()).pathname === RUN_PATH && response.headers()['content-type'] === 'text/event-stream';
  expect(dynamic.filter(isStream).map((response) => response.headers()['cache-control'])).toEqual(['no-cache, no-transform']);
  const missing = dynamic.filter(
    (response) =>
      !isStream(response) &&
      !(response.headers()['cache-control'] ?? '')
        .toLowerCase()
        .split(',')
        .map((part) => part.trim())
        .includes(NO_STORE),
  );
  expect(
    missing.map((response) => `${String(response.status())} ${response.request().method()} ${response.url()}: ${response.headers()['cache-control'] ?? '(none)'}`),
    'responses with no no-store',
  ).toEqual([]);
}
